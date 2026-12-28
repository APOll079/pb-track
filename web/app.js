'use strict';
/* pb-track dashboard — vanilla JS, no dependencies. */

const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const icon = (n) => `<svg aria-hidden="true"><use href="#${String(n).startsWith('p-') ? n : `i-${n}`}"/></svg>`;
// Launcher colors come from CSS variables, so a theme change restyles charts in place.
const lc = (l) => `var(--c-${String(l).replace(/[^a-z]/g, '')}, var(--accent))`;
const LNAME = { roblox: 'Roblox', ea: 'EA', ubisoft: 'Ubisoft', battlenet: 'Battle.net', epic: 'Epic', gog: 'GOG', wine: 'Wine', native: 'Native', steam: 'Steam', modrinth: 'Modrinth', prism: 'Prism Launcher', minecraft: 'Minecraft' };
const LORDER = ['roblox', 'ea', 'ubisoft', 'battlenet', 'epic', 'gog', 'wine', 'native', 'modrinth', 'prism', 'steam'];
/** Metric visibility from Settings (everything shows until the server says otherwise). */
const M = (k) => !(live.metrics && live.metrics[k] === false);
const fmtMs = (v) => (v == null ? '—' : `${v >= 100 ? Math.round(v) : (Math.round(v * 10) / 10).toFixed(1)} ms`);
const fmtMHz = (v) => (v == null ? null : `${nf.format(Math.round(v))} MHz`);
const fmtC = (v) => (v == null ? null : `${Math.round(v)}°C`);
const fmtW = (v) => (v == null ? null : `${Math.round(v)} W`);
const joinS = (...xs) => xs.filter(Boolean).join(' · ');
const DOW = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const nf = new Intl.NumberFormat('en-US');

// ---------- formatting ----------
function hrs(s) {
  s = s || 0;
  if (s >= 100 * 3600) return nf.format(Math.round(s / 3600)) + 'h';
  if (s >= 3600) return (s / 3600).toFixed(1).replace(/\.0$/, '') + 'h';
  if (s >= 60) return Math.round(s / 60) + 'm';
  return s > 0 ? '<1m' : '0h';
}
function hrsSplit(s) {
  const t = hrs(s);
  const m = t.match(/^([\d,.<]+)(\D+)$/);
  return m ? `${m[1]}<small>${m[2]}</small>` : esc(t);
}
function dur(s) {
  s = Math.max(0, Math.round(s || 0));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  if (h > 0) return m ? `${h}h ${m}m` : `${h}h`;
  if (m > 0) return `${m}m`;
  return `${s}s`;
}
function durLong(s) {
  s = Math.max(0, Math.round(s || 0));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  const u = (n, w) => `${n} ${w}${n === 1 ? '' : 's'}`;
  if (h > 0) return m ? `${u(h, 'hour')} ${u(m, 'minute')}` : u(h, 'hour');
  if (m > 0) return u(m, 'minute');
  return u(s, 'second');
}
const fmt1 = (v) => (v == null ? '—' : (Math.round(v * 10) / 10).toFixed(v >= 100 ? 0 : 1).replace(/\.0$/, ''));
const fmtFps = (v) => (v == null ? '—' : String(Math.round(v)));
const fmtPct = (v) => (v == null ? '—' : `${Math.round(v)}%`);
/** A share in percent (0–100) as a whole number; tiny non-zero shares read "<1%". */
const pct0 = (p) => (!(p > 0) ? '0%' : p < 1 ? '<1%' : `${Math.round(p)}%`);
/** Grid columns that never leave one card alone on a row: n ≤ 7 in one row, else two even rows. */
const balCols = (n, min = 150, gap = 12) => {
  const c = n <= 7 ? Math.max(1, n) : Math.ceil(n / 2);
  return `grid-template-columns:repeat(auto-fit,minmax(max(${min}px,calc((100% - ${(c - 1) * gap}px) / ${c})),1fr))`;
};
function fmtMB(v) {
  if (v == null) return '—';
  return v >= 1024 ? `${(v / 1024).toFixed(v >= 10240 ? 0 : 1)} GB` : `${Math.round(v)} MB`;
}
function clock(s) {
  s = Math.max(0, Math.floor(s));
  const p = (n) => String(n).padStart(2, '0');
  return `${p(Math.floor(s / 3600))}:${p(Math.floor((s % 3600) / 60))}:${p(s % 60)}`;
}
const pad2 = (n) => String(n).padStart(2, '0');
function pill(l, runner) {
  const name = LNAME[l] || 'Wine';
  return `<span class="pill" data-l="${esc(l)}">${esc(name)}${runner ? ` <span class="faint">· ${esc(runner)}</span>` : ''}</span>`;
}
function ext(url, label = 'Open on Roblox') {
  if (!url) return '';
  return `<a class="link-ext" href="${esc(url)}" target="_blank" rel="noopener noreferrer" onclick="event.stopPropagation()">${esc(label)} ${icon('ext')}</a>`;
}
const gameHref = (id) => (id === 'roblox' ? '#/library' : `#/game/${encodeURIComponent(id)}`);
const img = (src, cls, alt = '', fb = '') => `<img class="${cls}" src="${esc(src)}" alt="${esc(alt)}" loading="lazy" decoding="async"${fb ? ` data-fb="${esc(fb)}"` : ''}>`;
const mono = (name, wide) => `/media/mono.svg?n=${encodeURIComponent(name || '?')}&w=${wide ? 1 : 0}`;

// ---------- API ----------
async function api(path, opts = {}) {
  const headers = { ...(opts.headers || {}) };
  if (opts.method && opts.method !== 'GET') headers['X-PB-Track'] = '1';
  const r = await fetch(path, { ...opts, headers });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) {
    // A read-only mirror (server in receive mode) refuses every edit with 403 + read_only.
    const e = new Error(r.status === 403 && j.read_only ? 'This dashboard is a read-only mirror. Make changes on your desktop.' : (j.error || `${r.status} ${r.statusText}`));
    e.status = r.status;
    e.readOnly = !!j.read_only;
    throw e;
  }
  // Anything that changes data makes cached pages stale.
  if (opts.method && opts.method !== 'GET') { swrCache.clear(); platAt = 0; }
  return j;
}

/** Stale-while-revalidate GET: a page seen before shows at once from memory and
 *  is refreshed in the background. If the data changed, the page is redrawn in
 *  place, but never while a graph is open or a field has focus. */
const swrCache = new Map();
async function swr(path, maxAge = 15000) {
  const c = swrCache.get(path);
  const fetchIt = () => api(path).then((j) => { swrCache.set(path, { j, at: Date.now(), s: JSON.stringify(j) }); return j; });
  if (!c) return fetchIt();
  if (Date.now() - c.at > maxAge) {
    const route = location.hash;
    c.at = Date.now(); // one refresh at a time
    fetchIt().then((j) => {
      if (JSON.stringify(j) === c.s || location.hash !== route || $('.sperf') || $('.modal-wrap') || document.activeElement?.closest?.('#main input, #main select')) return;
      render({ soft: true });
    }).catch(() => {});
  }
  return c.j;
}
const post = (p, body) => api(p, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

function toast(msg, err = false, ms = 3200) {
  const t = document.createElement('div');
  t.className = 'toast' + (err ? ' err' : '');
  t.setAttribute('role', err ? 'alert' : 'status');
  t.textContent = msg;
  $('#toasts').appendChild(t);
  setTimeout(() => { t.style.opacity = '0'; t.style.transition = 'opacity .3s'; }, ms);
  setTimeout(() => t.remove(), ms + 400);
  return t;
}
/** GET that never throws: null when the endpoint is missing or fails. */
const apiSoft = (p) => api(p).catch(() => null);
/** Text that goes into a data-tip attribute (the tooltip renders it as HTML). */
const tipEsc = (s) => esc(esc(s));
const RO = () => !!live.read_only;
const plural = (n, w, ws = `${w}s`) => `${nf.format(n || 0)} ${n === 1 ? w : ws}`;

/** After an edit or an undo: forget cached data and redraw the page in place. */
function afterMutation() {
  swrCache.clear();
  gamesCache = null;
  perfForget();
  render({ soft: true });
}

/** A toast with an "Undo" button for an operation in the ops log. */
function toastUndo(msg, opId) {
  const t = toast(msg, false, 9000);
  if (opId == null || RO()) return;
  const b = document.createElement('button');
  b.className = 'btn sm';
  b.type = 'button';
  b.textContent = 'Undo';
  b.addEventListener('click', async () => {
    b.disabled = true;
    try { await post(`/api/ops/${encodeURIComponent(opId)}/undo`, {}); t.remove(); toast('Undone'); afterMutation(); } catch (e) { toast(e.message, true); b.disabled = false; }
  });
  t.classList.add('act');
  t.appendChild(b);
}

/** Modal dialog. Resolves with `collect(box)` (or true) on OK, false on cancel /
 *  Escape / backdrop. Tab stays inside the dialog; focus returns afterwards. */
function modal({ title, body, ok = 'Confirm', cancel = 'Cancel', danger = false, wide = false, collect, validate, onOpen }) {
  return new Promise((resolve) => {
    const prev = document.activeElement;
    const w = document.createElement('div');
    w.className = 'modal-wrap';
    w.innerHTML = `<div class="modal${wide ? ' wide' : ''}" role="dialog" aria-modal="true" aria-labelledby="modal-t">
      <h2 id="modal-t">${esc(title)}</h2><div class="modal-b">${body}</div>
      <div class="modal-f"><button type="button" class="btn ghost" data-m="0">${esc(cancel)}</button>${ok ? `<button type="button" class="btn ${danger ? 'danger-solid' : 'primary'}" data-m="1">${esc(ok)}</button>` : ''}</div></div>`;
    document.body.appendChild(w);
    const box = w.firstElementChild;
    const close = (v, nav = false) => { document.removeEventListener('keydown', key, true); w.remove(); if (!nav) prev?.focus?.(); resolve(v); };
    w._close = close;
    const confirmIt = () => { if (validate && !validate(box)) return; close(collect ? collect(box) : true); };
    function key(e) {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(false); return; }
      if (e.key === 'Enter' && e.target.matches?.('.modal input:not([type=checkbox]):not([type=file])') && ok) { e.preventDefault(); confirmIt(); return; }
      if (e.key !== 'Tab') return;
      const f = $$('button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea, a[href], [tabindex="0"]', box).filter((x) => x.offsetParent !== null);
      if (!f.length) return;
      const i = f.indexOf(document.activeElement);
      if (e.shiftKey && i <= 0) { e.preventDefault(); f[f.length - 1].focus(); } else if (!e.shiftKey && i === f.length - 1) { e.preventDefault(); f[0].focus(); } else if (i < 0) { e.preventDefault(); f[0].focus(); }
    }
    document.addEventListener('keydown', key, true);
    w.addEventListener('mousedown', (e) => { if (e.target === w) close(false); });
    w.addEventListener('click', (e) => {
      const b = e.target.closest('[data-m]');
      if (!b || b.disabled) return;
      if (b.dataset.m === '1') confirmIt(); else close(false);
    });
    onOpen?.(box);
    (box.querySelector('.modal-b input, .modal-b select') || box.querySelector('[data-m="1"]') || box.querySelector('button'))?.focus();
  });
}

/** What a bulk change would do (the server's preview), as modal content. */
function previewHTML(pv) {
  const ch = pv.changes || [];
  const t = pv.totals || {};
  const tot = joinS(t.games != null ? plural(t.games, 'game') : null, t.secs != null ? `${hrs(t.secs)} of playtime` : null, t.sessions != null ? plural(t.sessions, 'session') : null);
  const warn = (pv.warnings || []).length ? `<div class="warnbox">${pv.warnings.map((x) => `<div>${esc(x)}</div>`).join('')}</div>` : '';
  const shown = ch.slice(0, 200);
  const list = ch.length ? `<div class="pv-list"><table class="tbl"><tbody>${shown.map((c) => `<tr><td><b>${esc(c.name || c.id)}</b></td><td class="muted">${esc(c.effect || '')}</td></tr>`).join('')}</tbody></table>${ch.length > shown.length ? `<div class="faint" style="padding:8px 12px">+${ch.length - shown.length} more</div>` : ''}</div>` : '<div class="empty"><b>Nothing would change</b>The selection is already in that state.</div>';
  return `${tot ? `<p class="pv-tot">Affects ${esc(tot)}</p>` : ''}${warn}${list}`;
}

/** Every bulk action: ask the server for a preview, confirm, apply, offer Undo. */
async function previewApply(url, body, { title, verb = 'Apply', danger = false, done } = {}) {
  let pv;
  try { pv = await post(url, { ...body, preview: true }); } catch (e) { toast(e.status === 404 ? 'This needs a newer pb-track server.' : e.message, true); return false; }
  const empty = !(pv.changes || []).length;
  const ok = await modal({ title, body: previewHTML(pv), ok: empty ? null : verb, cancel: empty ? 'Close' : 'Cancel', danger, wide: true });
  if (!ok) return false;
  try {
    const r = await post(url, { ...body, preview: false });
    const n = (r.changes || pv.changes || []).length;
    const warn = (r.warnings || []).filter(Boolean);
    toastUndo(`${verb}: ${plural(n, 'change')}${warn.length ? `. ${warn.join(' ')}` : ''}`, r.op_id);
    done?.(r);
    return true;
  } catch (e) { toast(e.message, true); return false; }
}

// ---------- prefs ----------
const prefs = {
  get(k, d) { try { const v = localStorage.getItem('pbt.' + k); return v === null ? d : JSON.parse(v); } catch { return d; } },
  set(k, v) { try { localStorage.setItem('pbt.' + k, JSON.stringify(v)); } catch { /* private mode */ } },
};

// ---------- tooltip ----------
const tip = $('#tip');
document.addEventListener('mousemove', (e) => {
  if (e.target.closest && e.target.closest('.pchart svg')) return; // the chart draws its own tooltip
  const t = e.target.closest && e.target.closest('[data-tip]');
  if (!t) { tip.hidden = true; return; }
  tip.innerHTML = t.getAttribute('data-tip');
  tip.hidden = false;
  const w = tip.offsetWidth, h = tip.offsetHeight;
  let x = e.clientX + 14, y = e.clientY - h - 12;
  if (x + w > innerWidth - 8) x = e.clientX - w - 14;
  if (y < 8) y = e.clientY + 16;
  tip.style.left = x + 'px';
  tip.style.top = y + 'px';
});
document.addEventListener('scroll', () => { tip.hidden = true; }, true);

// Broken artwork falls back to a monogram.
document.addEventListener('error', (e) => {
  const el = e.target;
  if (el.tagName === 'IMG' && el.dataset.fb && el.src.indexOf(el.dataset.fb) === -1) {
    el.src = el.dataset.fb;
  }
}, true);

// ---------- theme (Pywal / default dark) ----------
let themeData = null;
let themeVer = null;
const themeKeys = new Set();

async function loadTheme() {
  try { themeData = await api('/api/theme'); } catch { themeData = null; }
  applyTheme();
}

function applyTheme() {
  const st = document.documentElement.style;
  for (const k of themeKeys) st.removeProperty(k);
  themeKeys.clear();
  const want = prefs.get('theme', 'pywal');
  const usePywal = want === 'pywal' && themeData && themeData.available;
  if (usePywal) {
    for (const [k, v] of Object.entries(themeData.vars || {})) {
      if (/^--[a-z0-9-]+$/.test(k) && typeof v === 'string' && !/[;{}<>]/.test(v)) { st.setProperty(k, v); themeKeys.add(k); }
    }
  }
  document.documentElement.dataset.theme = usePywal ? 'pywal' : 'default';
  const avail = !!(themeData && themeData.available);
  const why = themeData?.error ? `colors.json is invalid: ${esc(themeData.error)}` : `No Pywal colors at ${esc(themeData?.path || '~/.cache/wal/colors.json')}`;
  const seg = `<div class="seg sm">
    <button data-theme="pywal" class="${usePywal ? 'on' : ''}" ${avail ? '' : `disabled data-tip="${why}"`}>Pywal</button>
    <button data-theme="default" class="${usePywal ? '' : 'on'}">Default Dark</button></div>`;
  // The classic sidebar switch, and the Theme section in Settings.
  const side = $('#theme-toggle');
  if (side) side.innerHTML = `<span class="lbl">Theme</span>${seg}`;
  const set = $('#set-theme');
  if (set) set.innerHTML = seg;
  const tst = $('#set-theme-status');
  if (tst) tst.textContent = avail ? `Pywal colors from ${themeData.path}` : (themeData?.error ? `colors.json is invalid: ${themeData.error}` : `No Pywal colors at ${themeData?.path || '~/.cache/wal/colors.json'} — Default Dark is used.`);
}

document.addEventListener('click', (e) => {
  const b = e.target.closest('#theme-toggle [data-theme], #set-theme [data-theme]');
  if (!b || b.disabled) return;
  prefs.set('theme', b.dataset.theme);
  applyTheme();
});

// ---------- live state ----------
let live = { running: false, items: [] };
let metricsSig = '';
let uiSig = '';

// ---------- interface mode (Poweruser, from config.toml [ui]) ----------
const PU = () => !!(live.ui && live.ui.poweruser);
const UI = (k, d) => (live.ui && live.ui[k] != null ? live.ui[k] : d);

function applyMode() {
  document.body.classList.add('xui');
  document.body.classList.toggle('pu', PU());
  loadPlatforms();
}

// ---------- platforms (sidebar section and #/platform/<id>) ----------
let platforms = null;
let platAt = 0;
const PICON = { minecraft: 'p-cube', roblox: 'p-rbx', steam: 'p-steam', epic: 'p-epic' };
const PLAT_ALWAYS = ['minecraft', 'roblox', 'steam', 'epic'];
const pcolor = (p) => lc(p);

async function loadPlatforms(force) {
  if (!force && platforms && Date.now() - platAt < 60000) return platforms;
  platAt = Date.now();
  try { platforms = await api('/api/platforms'); } catch { platforms = platforms || []; }
  renderPlatforms();
  return platforms;
}

function renderPlatforms() {
  const el = $('#side-plat');
  if (!el) return;
  const cur = parseHash();
  const list = (platforms || PLAT_ALWAYS.map((id) => ({ id, label: LNAME[id], total_secs: 0, has_data: false })))
    .filter((p) => p.has_data || PLAT_ALWAYS.includes(p.id));
  const html = `<div class="side-h">Platforms</div>` + list.map((p) => `<a href="#/platform/${esc(p.id)}" data-plat="${esc(p.id)}" class="${cur.r === 'platform' && cur.arg === p.id ? 'on' : ''}" style="--pc:${pcolor(p.id)}">
      <span class="pico">${icon(PICON[p.id] || 'p-box')}</span><span class="pn">${esc(p.label)}</span><span class="ph">${p.total_secs ? hrs(p.total_secs) : ''}</span></a>`).join('');
  if (el._html !== html) { el.innerHTML = html; el._html = html; }
}

/** Which platform tab a library entry belongs to (mirrors src/platform.rs). */
function platformOf(g) {
  if (!g) return '';
  if (g.id === 'native:minecraft' || g.launcher === 'modrinth' || g.launcher === 'prism' || /minecraft/i.test(g.name || '')) return 'minecraft';
  if (g.kind === 'roblox' || g.kind === 'rollup' || g.launcher === 'roblox') return 'roblox';
  return g.launcher;
}
let savedMtime = null;
function applyTitle(t) {
  t = t || 'pb-track';
  const b = $('.brand-name');
  if (b && b.textContent !== t) b.textContent = t;
  if (document.title !== t) document.title = t;
}
let clockOffset = 0;
let liveSig = '';
const nowSec = () => Date.now() / 1000 + clockOffset;

async function pollLive() {
  try {
    const l = await api('/api/live');
    clockOffset = l.now - Date.now() / 1000;
    live = l;
    if (l.theme_version !== themeVer) { themeVer = l.theme_version; loadTheme(); }
    applyTitle(l.title);
    const us = JSON.stringify(l.ui || {});
    if (us !== uiSig) {
      const before = uiSig ? JSON.parse(uiSig) : null;
      uiSig = us;
      applyMode();
      // Layout switched elsewhere (another tab, config.toml): redraw, unless a graph is open.
      if (before && before.poweruser !== l.ui?.poweruser && !$('.sperf') && !location.hash.startsWith('#/settings')) render({ soft: true });
    }
    const ms = JSON.stringify(l.metrics || {});
    if (ms !== metricsSig) {
      const first = metricsSig === '';
      metricsSig = ms;
      // Visibility changed in another tab / from Settings: redraw what depends on it.
      if (!first && !location.hash.startsWith('#/settings')) {
        // Open graphs are redrawn in place rather than wiped by a full render.
        const open = $$('.sperf').filter((b) => b._t);
        if (open.length) open.forEach(drawPerf);
        else render();
      }
    }
    if (savedMtime && l.daemon_config_mtime != null && l.daemon_config_mtime >= savedMtime) {
      savedMtime = null;
      setSaveState('ok', 'Saved · daemon reloaded');
    }
  } catch {
    live = { running: false, items: [], offline: true, read_only: live.read_only, mirror: live.mirror, mode: live.mode };
  }
  applyRO();
  const sig = JSON.stringify(live.items.map((i) => [i.id, i.started_at, i.name, i.icon, i.banner, i.in_menus, i.place_id, i.server?.key, i.server?.label])) + live.running;
  if (sig !== liveSig) {
    liveSig = sig;
    renderSideLive();
    const h = $('#hero');
    if (h) h.outerHTML = heroHTML();
  }
  const hp = $('#hero-perf');
  if (hp) hp.innerHTML = perfStrip(live.items[0]);
  tickTimers();
}

/** Read-only mirror (server in receive mode): a slim banner and no write controls. */
let roSig = null;
function applyRO() {
  const ro = RO();
  document.body.classList.toggle('ro', ro);
  const b = $('#ro-banner');
  if (b) {
    b.hidden = !ro;
    const m = live.mirror || {};
    const stale = ro && (!!m.stale || !m.seen_at);
    b.classList.toggle('stale', stale);
    const html = ro ? `${icon('cloud')}<span>Mirror of your desktop · last update ${esc(m.seen_label || 'never')}</span>${stale ? '<span class="badge warn">stale</span>' : ''}` : '';
    if (b._h !== html) { b.innerHTML = html; b._h = html; }
  }
  if (roSig !== null && roSig !== ro && !$('.sperf')) render({ soft: true });
  roSig = ro;
}

function tickTimers() {
  const n = nowSec();
  $$('.js-timer').forEach((el) => { el.textContent = clock(n - Number(el.dataset.start)); });
}

function renderSideLive() {
  const foot = $('#side-foot');
  // Quiet when all is well; a dot only appears when something needs attention.
  if (live.offline) foot.innerHTML = '<span class="foot-warn">Dashboard offline</span>';
  else if (live.running) foot.innerHTML = `<span data-tip="pb-track daemon, pid ${esc(live.pid)}">Tracking</span>`;
  else if (live.mode === 'receive') foot.innerHTML = live.mirror?.stale ? '<span class="foot-warn">Desktop hasn’t synced lately</span>' : '<span>Mirror of your desktop</span>';
  else foot.innerHTML = '<span class="foot-warn">Not tracking: daemon stopped</span>';
  const main = live.items[0];
  $('#side-live').innerHTML = main
    ? `<a class="mini" href="${gameHref(main.id)}">${img(main.icon, '', main.name, mono(main.name))}<div class="t"><div class="n">${esc(main.name)}</div><div class="c"><span class="js-timer" data-start="${main.started_at}">--:--:--</span></div></div></a>`
    : '';
}

function heroHTML() {
  const main = live.items[0];
  if (!main) {
    const sub = live.running ? 'pb-track is watching for games in the background.' : (live.offline ? 'Can’t reach the dashboard server.' : 'Start it with <code>systemctl --user start pb-track</code>.');
    return `<section class="hero" id="hero"><div class="bg"></div>
      <div class="hero-in" style="grid-template-columns:1fr auto">
      <div><div class="eyebrow idle">Idle</div><h2>Nothing running</h2><div class="meta">${sub}</div></div><div></div></div></section>`;
  }
  const others = live.items.slice(1);
  const links = [];
  if (main.roblox_url) links.push(ext(main.roblox_url, main.in_menus ? 'Open Roblox' : 'Open on Roblox'));
  if (main.secondary_url) links.push(ext(main.secondary_url, 'Archived original'));
  return `<section class="hero" id="hero">
    <div class="bg" style="background-image:url('${esc(main.banner)}')"></div>
    <div class="hero-in">
      <a href="${gameHref(main.id)}">${img(main.icon, 'art', main.name, mono(main.name))}</a>
      <div style="min-width:0">
        <div class="eyebrow">Live now${main.in_menus ? ' · in the Sober menu' : ''}</div>
        <h2><a href="${gameHref(main.id)}">${esc(main.name)}</a></h2>
        <div class="meta">${pill(main.launcher, main.runner)}${M('patch_badges') && main.runtime && main.runtime !== 'native' ? `<span class="tag" data-tip="Compatibility runtime">${esc(main.runtime)}</span>` : ''}${links.join('')}</div>
        ${main.server ? `<div class="srv-now"><span class="lbl">${main.server.kind === 'source' && main.server.label.endsWith('(local)') ? 'Map' : 'Server'}</span><b>${esc(main.server.label)}</b><span class="faint">for <span class="js-timer" data-start="${main.server.started_at}">${clock(nowSec() - main.server.started_at)}</span></span></div>` : ''}
        <div class="perf-strip" id="hero-perf">${perfStrip(main)}</div>
      </div>
      <div class="timer"><span class="js-timer" data-start="${main.started_at}">${clock(nowSec() - main.started_at)}</span>
        <small>${main.in_menus ? (main.menu_since ? 'in the menu' : 'Sober open') : 'this session'}</small>${main.in_menus && main.menu_since && main.app_started_at ? `<small class="faint">Sober open <span class="js-timer" data-start="${main.app_started_at}">${clock(nowSec() - main.app_started_at)}</span></small>` : ''}</div>
    </div>
    ${others.length ? `<div class="hero-others">${others.map((o) => `<a class="chip" href="${gameHref(o.id)}">${img(o.icon, '', o.name, mono(o.name))}${esc(o.name)} <span class="faint js-timer" data-start="${o.started_at}"></span></a>`).join('')}</div>` : ''}
  </section>`;
}

/** Live FPS / frame time / GPU / CPU / RAM / VRAM readout, filtered by the metric toggles. */
function perfStrip(item) {
  const p = item && item.perf;
  const fresh = p && nowSec() - p.at < 15;
  const v = (x) => (fresh ? x : null);
  const src = fresh && p.fps_source ? { mangohud: 'MangoHud', external: 'external feed', sober: 'Sober log' }[p.fps_source] || p.fps_source : null;
  const hwsrc = fresh && p.hw_source ? (p.hw_source === 'mangohud' ? 'MangoHud log' : 'system sensors') : null;
  const cell = (k, val, sub, color, tipText) => `<div class="pcell" ${tipText ? `data-tip="${esc(tipText)}"` : ''}><span class="k"><i style="background:${color}"></i>${k}</span><span class="v">${val}</span><span class="s">${sub || '&nbsp;'}</span></div>`;
  const cells = [];
  if (M('live_fps')) {
    const fpsSub = fresh && p.loading ? 'loading…' : joinS(M('avg_fps') && fresh && p.avg_fps != null ? `avg ${fmtFps(p.avg_fps)}` : null, M('p1_low') && fresh && p.p1_low_fps != null ? `1% ${fmtFps(p.p1_low_fps)}` : null) || (src ? '' : 'no FPS source');
    cells.push(cell('FPS', fresh && p.loading ? '…' : fmtFps(v(p?.fps)), fpsSub, 'var(--series-fps)', src ? `FPS from ${src}${p.loading ? ' (loading stall filtered)' : ''}` : 'Enable MangoHud logging or POST /api/live/fps to see FPS'));
  }
  if (M('frametime')) cells.push(cell('Frame time', fmtMs(v(p?.frametime_ms)), '', 'var(--series-ft)', 'Average frame time since the last sample'));
  if (M('gpu_pct') || M('gpu_mhz') || M('gpu_temp') || M('gpu_power')) {
    const sub = joinS(M('gpu_mhz') && fresh ? fmtMHz(p.gpu_mhz) : null, M('gpu_temp') && fresh ? fmtC(p.gpu_temp) : null, M('gpu_power') && fresh ? fmtW(p.gpu_w) : null);
    const name = live.gpu_name ? live.gpu_name.replace(/^NVIDIA (GeForce )?/, '') : '';
    cells.push(cell('GPU', M('gpu_pct') ? fmtPct(v(p?.gpu_pct)) : (fresh && p.gpu_temp != null ? fmtC(p.gpu_temp) : '—'), sub || esc(name) || (fresh ? '' : 'no data'), 'var(--series-gpu)', joinS(name, hwsrc ? `from ${hwsrc}` : null, fresh && p.gpu_mem_mhz != null && M('gpu_mhz') ? `memory ${fmtMHz(p.gpu_mem_mhz)}` : null)));
  }
  if (M('cpu_pct') || M('cpu_mhz') || M('cpu_temp') || M('cpu_power')) {
    const sub = joinS(M('cpu_mhz') && fresh ? fmtMHz(p.cpu_mhz) : null, M('cpu_temp') && fresh ? fmtC(p.cpu_temp) : null, M('cpu_power') && fresh ? fmtW(p.cpu_w) : null);
    cells.push(cell('CPU', M('cpu_pct') ? fmtPct(v(p?.cpu_pct)) : (fresh && p.cpu_temp != null ? fmtC(p.cpu_temp) : '—'), sub || (fresh && p.sys_cpu_pct != null ? `system ${fmtPct(p.sys_cpu_pct)}` : ''), 'var(--series-cpu)', joinS('Game process tree, % of all cores', fresh && p.sys_cpu_pct != null ? `system ${fmtPct(p.sys_cpu_pct)}` : null, hwsrc ? `clocks/temps from ${hwsrc}` : null)));
  }
  if (M('game_ram')) cells.push(cell('Game RAM', fmtMB(v(p?.ram_mb)), 'resident', 'var(--series-ram)', 'Resident memory of the game (anti-cheat and launcher stubs excluded)'));
  if (M('sys_ram')) cells.push(cell('System RAM', fmtPct(v(p?.sys_ram_pct)), 'in use', 'var(--series-sysram)'));
  if (M('vram')) cells.push(cell('VRAM', fmtMB(v(p?.vram_mb)), fresh && p.vram_total_mb ? `of ${fmtMB(p.vram_total_mb)}` : '', 'var(--series-vram)'));
  return cells.join('') || '<div class="faint" style="padding:6px 2px">All live metrics are hidden in Settings.</div>';
}

// ---------- charts ----------
function hoursChart(hours, peak) {
  const max = Math.max(1, ...hours);
  const bars = hours.map((v, h) => {
    const cls = v === 0 ? 'zero' : (h === peak ? 'peak' : '');
    return `<div class="b ${cls}" data-tip="<b>${pad2(h)}:00–${pad2((h + 1) % 24)}:00</b><br>${esc(dur(v))}"><i style="height:${Math.max(1.5, (v / max) * 100)}%"></i></div>`;
  }).join('');
  const axis = hours.map((_, h) => `<span>${h % 3 === 0 ? pad2(h) : ''}</span>`).join('');
  return `<div class="bars">${bars}</div><div class="axis">${axis}</div>`;
}

function dowChart(dow) {
  const max = Math.max(1, ...dow);
  const top = dow.indexOf(Math.max(...dow));
  return `<div class="dow">${dow.map((v, i) => `<div class="r ${i === top && v > 0 ? 'top' : ''}" data-tip="<b>${DOW[i]}</b><br>${esc(dur(v))}"><span class="l">${DOW[i]}</span><span class="t"><i style="width:${(v / max) * 100}%"></i></span><span class="v">${hrs(v)}</span></div>`).join('')}</div>`;
}

function heatmap(heat) {
  const vals = heat.map((d) => d.secs).filter((s) => s > 0).sort((a, b) => a - b);
  const q = (p) => vals.length ? vals[Math.min(vals.length - 1, Math.floor(p * vals.length))] : 0;
  const t1 = q(0.25), t2 = q(0.5), t3 = q(0.8);
  const level = (s) => (s <= 0 ? 0 : s <= t1 ? 1 : s <= t2 ? 2 : s <= t3 ? 3 : 4);
  const cells = heat.map((d) => {
    if (d.secs < 0) return '<i class="fut"></i>';
    const [y, m, dd] = d.date.split('-').map(Number);
    const label = `${MONTHS[m - 1]} ${dd}, ${y}`;
    return `<i data-l="${level(d.secs)}" data-tip="<b>${label}</b><br>${d.secs > 0 ? esc(dur(d.secs)) : 'No play'}"></i>`;
  }).join('');
  const cols = Math.ceil(heat.length / 7);
  let months = '';
  for (let c = 0; c < cols; c++) {
    const first = heat.slice(c * 7, c * 7 + 7).find((d) => d.date.endsWith('-01'));
    months += `<span>${first && c < cols - 1 ? MONTHS[Number(first.date.split('-')[1]) - 1] : ''}</span>`;
  }
  const active = vals.length;
  return `<div class="heat-wrap"><div class="heat-months">${months}</div><div class="heat">${cells}</div></div>
    <div class="heat-legend"><span style="margin-right:auto">${active} active day${active === 1 ? '' : 's'} in the past year</span>Less <i style="background:var(--heat-0)"></i><i style="background:var(--heat-1)"></i><i style="background:var(--heat-2)"></i><i style="background:var(--heat-3)"></i><i style="background:var(--heat-4)"></i> More</div>`;
}

function niceStep(maxH) {
  const steps = [0.25, 0.5, 1, 2, 3, 5, 10, 20, 25, 50, 100, 200, 500];
  for (const s of steps) if (maxH / s <= 4) return s;
  return 1000;
}

function stackedChart(series, launchers, off) {
  const on = launchers.filter((l) => !off.includes(l));
  const totals = series.map((p) => on.reduce((a, l) => a + (p.by[l] || 0), 0));
  const maxS = Math.max(...totals, 0);
  if (maxS === 0) return '<div class="empty"><b>No tracked sessions in this range</b>Live and backfilled sessions show up here.</div>';
  const step = niceStep(maxS / 3600) * 3600;
  const top = Math.ceil(maxS / step) * step;
  let grid = '';
  for (let v = 0; v <= top; v += step) grid += `<div style="bottom:${(v / top) * 100}%"><span>${hrs(v)}</span></div>`;
  const every = series.length > 20 ? 5 : series.length > 14 ? 4 : 1;
  const cols = series.map((p, i) => {
    const segs = on.filter((l) => p.by[l]).map((l) => `<i style="height:${(p.by[l] / top) * 100}%;background:${lc(l)}"></i>`).join('');
    const rows = on.filter((l) => p.by[l]).map((l) => `<div class="row"><i style="background:${lc(l)}"></i>${LNAME[l] || l}<span style="margin-left:auto;padding-left:12px">${esc(dur(p.by[l]))}</span></div>`).join('');
    return `<div class="col" data-tip="<b>${esc(p.label)}</b> · ${esc(dur(totals[i]))}${rows ? '<br>' + rows.replace(/"/g, '&quot;') : ''}">${segs}</div>`;
  }).join('');
  const axis = series.map((p, i) => `<span>${(series.length - 1 - i) % every === 0 ? esc(p.label) : ''}</span>`).join('');
  return `<div class="stack-outer"><div class="stack"><div class="stack-grid">${grid}</div>${cols}</div><div class="stack-axis">${axis}</div></div>`;
}

// ---------- router ----------
const main = $('#main');
let renderToken = 0;
const routes = { '': viewOverviewX, library: viewLibrary, sessions: viewSessions, stats: viewStats, game: viewGame, manage: viewManage, settings: viewSettings, platform: viewPlatform };

function parseHash() {
  const h = location.hash.replace(/^#\/?/, '');
  const [r, ...rest] = h.split('/');
  return { r: r || '', arg: rest.length ? decodeURIComponent(rest.join('/')) : null };
}

function routeFn(r) {
  return routes[r] || viewOverviewX;
}

async function render(opts = {}) {
  const { r, arg } = parseHash();
  const fn = routeFn(r);
  const token = ++renderToken;
  $$('.nav a').forEach((a) => a.classList.toggle('on', a.dataset.route === (r === 'game' ? 'library' : (r || 'overview'))));
  $$('#side-plat [data-plat]').forEach((a) => a.classList.toggle('on', r === 'platform' && a.dataset.plat === arg));
  const y = window.scrollY;
  // Session select mode belongs to the page it was turned on in.
  if (!opts.soft) { sessSel.clear(); document.body.classList.remove('sselect'); }
  // A dialog belongs to the page that opened it: navigating away cancels it.
  // Focus goes to the main area rather than back to a control that is about to be replaced.
  if (!opts.soft && $('.modal-wrap')) { $$('.modal-wrap').forEach((w) => w._close?.(false, true)); main.focus({ preventScroll: true }); }
  // A soft render (background refresh) keeps the old page up until the new one is ready.
  if (!opts.soft) main.innerHTML = '<div class="page"><div class="skel" style="height:196px"></div><div class="kpis">' + '<div class="skel" style="height:96px"></div>'.repeat(4) + '</div></div>';
  try {
    const html = await fn(arg);
    if (token !== renderToken) return;
    main.innerHTML = `<div class="page">${html}</div>`;
    window.scrollTo(0, opts.soft ? y : 0);
    afterRender[r || '']?.(arg);
    tickTimers();
  } catch (e) {
    if (token !== renderToken) return;
    main.innerHTML = `<div class="page"><div class="card empty"><b>Something went wrong</b>${esc(e.message)}</div></div>`;
  }
}
const afterRender = {};
window.addEventListener('hashchange', render);
// A link to the page already shown fires no hashchange: render it anyway, so
// every nav link and button responds on the first click.
document.addEventListener('click', (e) => {
  if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
  const a = e.target.closest('a[href^="#"]');
  if (!a) return;
  const norm = (h) => (h || '').replace(/^#\/?/, '');
  if (norm(a.getAttribute('href')) === norm(location.hash)) { e.preventDefault(); render(); }
});

// ---------- overview ----------
let insightsCache = null;


function stackCardInner(ins) {
  const mode = prefs.get('stackMode', 'daily');
  const off = prefs.get('stackOff', []);
  const ls = ins.launchers.length ? ins.launchers : [];
  const legend = ls.map((l) => `<button data-l="${l}" class="${off.includes(l) ? 'off' : ''}"><i style="background:${lc(l)}"></i>${LNAME[l] || l}</button>`).join('');
  const sub = { daily: 'Last 30 days', weekly: 'Last 26 weeks', monthly: 'Last 12 months' }[mode];
  return `<div class="ch-head"><div><h3>Playtime over time</h3><div class="ch-sub">${sub}, by source</div></div>
    <div style="display:flex;gap:10px;align-items:center;flex-wrap:wrap"><div class="legend" id="stack-legend">${legend}</div>
    <div class="seg" id="stack-mode">${['daily', 'weekly', 'monthly'].map((m) => `<button data-m="${m}" class="${m === mode ? 'on' : ''}">${m[0].toUpperCase() + m.slice(1)}</button>`).join('')}</div></div></div>
    ${stackedChart(ins.stacked[mode], ls, off)}`;
}

afterRender[''] = () => {
  $('#ins-launcher')?.addEventListener('change', (e) => { prefs.set('insLauncher', e.target.value); render(); });
  const card = $('#stack-card');
  card?.addEventListener('click', (e) => {
    const m = e.target.closest('[data-m]');
    const l = e.target.closest('#stack-legend [data-l]');
    if (m) prefs.set('stackMode', m.dataset.m);
    if (l) {
      const off = prefs.get('stackOff', []);
      const k = l.dataset.l;
      prefs.set('stackOff', off.includes(k) ? off.filter((x) => x !== k) : [...off, k]);
    }
    if (m || l) card.innerHTML = stackCardInner(insightsCache);
  });
};

// ---------- library ----------
let libData = null;

function libQuery() {
  return `/api/games?rollup=${prefs.get('rollup', false) ? 1 : 0}&baseline=${prefs.get('baseline', true) ? 1 : 0}`;
}

async function viewLibrary() {
  libData = await api(libQuery());
  return `<div class="page-head"><div><h1>Library</h1><div class="sub">${libData.games.length} games · ${hrs(libData.grand_total_secs)} ${prefs.get('baseline', true) ? 'including' : 'excluding'} historical baseline</div></div></div>
    <div class="toolbar">
      <div class="seg" id="lib-view"><button data-v="grid" class="${prefs.get('libView', 'grid') === 'grid' ? 'on' : ''}">${icon('grid')}Cards</button><button data-v="table" class="${prefs.get('libView', 'grid') === 'table' ? 'on' : ''}">${icon('list')}Table</button></div>
      <label class="toggle"><input type="checkbox" id="lib-rollup" ${prefs.get('rollup', false) ? 'checked' : ''}><span class="sw"></span>Roll up Roblox experiences</label>
      <label class="toggle"><input type="checkbox" id="lib-baseline" ${prefs.get('baseline', true) ? 'checked' : ''}><span class="sw"></span>Include historical baseline</label>
      <label class="toggle" id="lib-covers-l" ${prefs.get('libView', 'grid') === 'grid' ? '' : 'hidden'}><input type="checkbox" id="lib-covers" ${prefs.get('libCovers', false) ? 'checked' : ''}><span class="sw"></span>Portrait covers</label>
      <span class="grow"></span>
      <input class="field" id="lib-q" placeholder="Filter games…" value="${esc(prefs.get('libQ', ''))}" style="width:200px">
      <select class="field" id="lib-sort">${[['total', 'Most played'], ['last', 'Recently played'], ['sessions', 'Most sessions'], ['fps', 'Highest avg FPS'], ['name', 'Name']].map(([v, l]) => `<option value="${v}" ${prefs.get('libSort', 'total') === v ? 'selected' : ''}>${l}</option>`).join('')}</select>
    </div>
    <div id="lib-body">${libBody()}</div>`;
}

function sortedGames() {
  const q = prefs.get('libQ', '').toLowerCase();
  const sort = prefs.get('libSort', 'total');
  const dir = prefs.get('libDir', -1);
  const key = { total: (g) => g.total_secs, last: (g) => g.last_played || 0, first: (g) => g.first_played || 0, sessions: (g) => g.sessions, name: (g) => g.name.toLowerCase(), avg: (g) => g.avg_secs, fps: (g) => g.avg_fps ?? -1, share: (g) => g.share, source: (g) => g.launcher }[sort] || ((g) => g.total_secs);
  const gs = libData.games.filter((g) => !q || g.name.toLowerCase().includes(q));
  const ranked = new Map([...libData.games].sort((a, b) => b.total_secs - a.total_secs).map((g, i) => [g.id, i + 1]));
  const asc = sort === 'name' || sort === 'source';
  const d = asc ? -dir : dir;
  gs.sort((a, b) => {
    const x = key(a), y = key(b);
    const c = typeof x === 'string' ? x.localeCompare(y) : x - y;
    return c * d || b.total_secs - a.total_secs;
  });
  return { gs, ranked };
}

function artButtons(g) {
  if (g.kind !== 'app') return '';
  return `<button class="btn sm ghost" data-w data-upload="${esc(g.id)}" data-kind="icon" title="Upload square icon">${icon('image')}Icon</button><button class="btn sm ghost" data-w data-upload="${esc(g.id)}" data-kind="banner" title="Upload 16:9 banner">${icon('upload')}Banner</button>`;
}

function libBody() {
  const { gs, ranked } = sortedGames();
  if (!gs.length) return '<div class="card empty"><b>No games yet</b>Play something, import your historical baseline or read past Sober logs (<code>pb-track backfill</code>).</div>';
  if (prefs.get('libView', 'grid') === 'grid' && prefs.get('libCovers', false)) return coverGrid(gs, ranked);
  if (prefs.get('libView', 'grid') === 'grid') {
    return `<div class="lib-grid">${gs.map((g) => {
      const col = lc(g.launcher);
      const sub = g.kind === 'rollup' ? `${g.experiences} experiences` : `${nf.format(g.sessions)} session${g.sessions === 1 ? '' : 's'}${g.sessions ? ` · avg ${dur(g.avg_secs)}` : ''}`;
      const link = g.kind === 'rollup' ? `<button class="btn sm ghost" data-unroll="1">${icon('layers')}Show experiences</button>` : (g.roblox_url ? ext(g.roblox_url) : artButtons(g));
      return `<article class="gcard">
        <a class="ban" href="${gameHref(g.id)}" ${g.kind === 'rollup' ? 'data-unroll="1"' : ''}>${img(g.banner, '', g.name, mono(g.name, true))}<span class="rank">#${ranked.get(g.id)}</span><span class="hrs">${hrs(g.total_secs)}</span>${img(g.icon, 'ic icon-img', '', mono(g.name))}</a>
        <div class="body"><a class="title" href="${gameHref(g.id)}" ${g.kind === 'rollup' ? 'data-unroll="1"' : ''}>${esc(g.name)}</a>
          <div class="row">${pill(g.launcher, g.runner)}<span>${pct0(g.share * 100)} of total</span></div>
          <div class="share" style="--pc:${col}"><i style="width:${Math.max(1, g.share * 100)}%"></i></div>
          <div class="row"><span>${sub}${M('avg_fps') && g.avg_fps != null ? ` · <span class="fps-tag" data-tip="Average FPS over sessions with FPS data">${fmtFps(g.avg_fps)} FPS</span>` : ''}</span><span data-tip="First played ${esc(g.first_played_label || '')}">${g.last_played_label ? esc(g.last_played_label) : esc(g.first_played_label || '')}</span></div>
          <div class="foot">${link}</div>
        </div></article>`;
    }).join('')}</div>`;
  }
  const sort = prefs.get('libSort', 'total');
  const dirNow = (['name', 'source'].includes(sort) ? -1 : 1) * prefs.get('libDir', -1);
  const th = (k, l, r = false) => `<th class="sortable ${r ? 'r' : ''}" data-sort="${k}">${l}${sort === k ? `<span class="arr">${dirNow < 0 ? '↓' : '↑'}</span>` : ''}</th>`;
  return `<div class="card" style="overflow:auto"><table class="tbl"><thead><tr><th class="r">#</th>${th('name', 'Game')}${th('source', 'Source')}${th('total', 'Total', true)}${th('share', 'Share')}${th('sessions', 'Sessions', true)}${th('avg', 'Avg session', true)}${th('fps', 'Avg FPS', true)}${th('first', 'First played')}${th('last', 'Last played')}<th></th></tr></thead><tbody>
    ${gs.map((g) => `<tr><td class="r faint">${ranked.get(g.id)}</td>
      <td><a class="gname" href="${gameHref(g.id)}" ${g.kind === 'rollup' ? 'data-unroll="1"' : ''}>${img(g.icon, 'icon-img', '', mono(g.name))}<b>${esc(g.name)}</b></a></td>
      <td>${pill(g.launcher, g.runner)}</td><td class="r"><b>${hrs(g.total_secs)}</b></td>
      <td><div class="share" style="--pc:${lc(g.launcher)}"><i style="width:${Math.max(1, g.share * 100)}%"></i></div></td>
      <td class="r">${nf.format(g.sessions)}</td><td class="r">${g.sessions ? dur(g.avg_secs) : '—'}</td><td class="r">${fmtFps(g.avg_fps)}</td>
      <td class="muted">${esc(g.first_played_label || '—')}</td>
      <td class="muted">${esc(g.last_played_label || (g.baseline_secs ? 'Baseline only' : '—'))}</td>
      <td class="r">${g.roblox_url && g.kind !== 'rollup' ? ext(g.roblox_url, 'Roblox') : artButtons(g)}</td></tr>`).join('')}
  </tbody></table></div>`;
}

/** Portrait (2:3) cards: the game's cover when it has one, else its banner and icon. */
function coverGrid(gs, ranked) {
  return `<div class="lib-grid covers">${gs.map((g) => {
    const un = g.kind === 'rollup' ? 'data-unroll="1"' : '';
    const art = g.has_cover && g.cover
      ? img(g.cover, 'cv-img', g.name, mono(g.name))
      : `<span class="cv-fb">${img(g.banner, 'bg', '', mono(g.name, true))}${img(g.icon, 'ic icon-img', g.name, mono(g.name))}</span>`;
    return `<a class="ccard" href="${gameHref(g.id)}" ${un}><span class="cv">${art}<span class="rank">#${ranked.get(g.id)}</span><span class="hrs">${hrs(g.total_secs)}</span></span>
      <span class="cbody"><b>${esc(g.name)}</b><span class="row">${pill(g.launcher)}<span class="faint">${esc(g.last_played_label || '')}</span></span></span></a>`;
  }).join('')}</div>`;
}

afterRender.library = () => {
  const body = $('#lib-body');
  const redraw = () => { body.innerHTML = libBody(); };
  $('#lib-view').addEventListener('click', (e) => { const b = e.target.closest('[data-v]'); if (!b) return; prefs.set('libView', b.dataset.v); $$('#lib-view button').forEach((x) => x.classList.toggle('on', x === b)); $('#lib-covers-l').hidden = b.dataset.v !== 'grid'; redraw(); });
  $('#lib-covers').addEventListener('change', (e) => { prefs.set('libCovers', e.target.checked); redraw(); });
  $('#lib-rollup').addEventListener('change', (e) => { prefs.set('rollup', e.target.checked); render(); });
  $('#lib-baseline').addEventListener('change', (e) => { prefs.set('baseline', e.target.checked); render(); });
  $('#lib-q').addEventListener('input', (e) => { prefs.set('libQ', e.target.value); redraw(); });
  $('#lib-sort').addEventListener('change', (e) => { prefs.set('libSort', e.target.value); prefs.set('libDir', -1); redraw(); });
  body.addEventListener('click', (e) => {
    const s = e.target.closest('[data-sort]');
    if (s) {
      const k = s.dataset.sort;
      if (prefs.get('libSort', 'total') === k) prefs.set('libDir', -prefs.get('libDir', -1)); else { prefs.set('libSort', k); prefs.set('libDir', -1); }
      $('#lib-sort').value = ['total', 'last', 'sessions', 'fps', 'name'].includes(k) ? k : $('#lib-sort').value;
      redraw();
    }
    if (e.target.closest('[data-unroll]')) { e.preventDefault(); prefs.set('rollup', false); render(); }
  });
};

// ---------- uploads ----------
let uploadTarget = null;
document.addEventListener('click', (e) => {
  const b = e.target.closest('[data-upload]');
  if (!b) return;
  e.preventDefault();
  e.stopPropagation();
  uploadTarget = { id: b.dataset.upload, kind: b.dataset.kind };
  $('#file-pick').value = '';
  $('#file-pick').click();
});
$('#file-pick').addEventListener('change', async (e) => {
  const f = e.target.files[0];
  if (!f || !uploadTarget) return;
  try {
    await api(`/api/games/${encodeURIComponent(uploadTarget.id)}/media?kind=${uploadTarget.kind}`, { method: 'POST', headers: { 'Content-Type': f.type || 'application/octet-stream' }, body: f });
    toast(`${ART_LABEL[uploadTarget.kind] || 'Image'} updated`);
    artCache.delete(uploadTarget.id);
    afterMutation();
  } catch (err) { toast(err.message, true); }
});

// ---------- game detail ----------
async function viewGame(id) {
  const g = await swr(`/api/games/${encodeURIComponent(id)}`);
  gameData = g;
  const ins = g.insights;
  const stat = (k, v, s = '', cls = '') => `<div class="kpi ${cls}"><div class="k">${k}</div><div class="v">${v}</div>${s ? `<div class="s">${s}</div>` : ''}</div>`;
  const sess = g.session_list;
  const nStats = M('avg_fps') ? 8 : 7;
  const isRbx = platformOf(g) === 'roblox';
  return `<div class="gpage">${gameHeroHTML(g)}
    <div class="stat-row" style="${balCols(nStats)}">
      ${stat('Total playtime', hrsSplit(g.total_secs), g.baseline_secs ? `${hrs(g.baseline_secs)} baseline` : '')}
      ${stat('Tracked', hrsSplit(g.tracked_secs), isRbx ? 'live + Sober logs' : 'recorded live')}
      ${stat('Sessions', nf.format(g.sessions))}
      ${stat('Average session', g.sessions ? esc(dur(g.avg_secs)) : '—')}
      ${stat('Longest session', g.longest_secs ? esc(dur(g.longest_secs)) : '—')}
      ${M('avg_fps') ? stat('Avg FPS', fmtFps(g.avg_fps), g.avg_fps != null ? 'time-weighted' : 'no FPS data yet') : ''}
      ${stat('First played', esc(g.first_played_label || '—'), '', 'kpi-date')}
      ${stat('Last played', esc(g.last_played_label || '—'), '', 'kpi-date')}
    </div>
    ${gameDetailsHTML(g)}
    ${gameGraphHTML(g)}
    ${gamePerfHTML(g.perf)}
    ${gameServersHTML(g)}
    <div class="section"><div class="grid-2">
      <div class="card chart-card"><div class="ch-head"><div><h3>Time of day</h3><div class="ch-sub">${ins.peak_hour != null ? `Usually around ${pad2(ins.peak_hour)}:00${ins.archetype ? ` · ${esc(String(ins.archetype).toLowerCase())}` : ''}` : 'No tracked sessions yet'}</div></div></div>${hoursChart(ins.hours, ins.peak_hour)}</div>
      <div class="card chart-card"><div class="ch-head"><div><h3>Day of week</h3></div></div>${dowChart(ins.dow)}</div>
    </div>
    <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Last 30 days</h3></div></div>${stackedChart(ins.stacked.daily, ins.launchers, [])}</div>
    <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Activity</h3></div></div>${heatmap(ins.heatmap)}</div></div>
    ${g.kind !== 'rollup' ? `<div class="section" id="art-sec">${artPanelHTML(g, artCache.get(g.id))}</div>` : ''}
    <div class="section"><div class="section-head"><h2>Sessions</h2><div class="sh-r"><span class="hint">${sess.length} session${sess.length === 1 ? '' : 's'}</span>${sess.length ? selModeBtn() : ''}</div></div>
      ${sess.length ? sessionGroups(sess) : '<div class="card empty"><b>No timestamped sessions</b>Only historical baseline time so far (from before tracking began).</div>'}</div>
    <div class="bulkbar" id="sess-bar"></div></div>`;
}

// Game page: storefront hero and detail sections ---------------------------
/** Schemes a game link may use; anything else (javascript:, data:, file:) is dropped. */
const LINK_OK = /^(https?:\/\/|steam:\/\/|heroic:\/\/|lutris:|roblox:\/\/|com\.epicgames\.launcher:\/\/)\S+$/i;
const isWebUrl = (u) => /^https?:\/\//i.test(u);
/** Web pages open in a new tab; launcher schemes (steam://, heroic://, lutris:, roblox://) stay plain links. */
const linkAttrs = (u) => `href="${esc(u)}" rel="noopener noreferrer"${isWebUrl(u) ? ' target="_blank"' : ''}`;
function linkWhere(u) {
  if (isWebUrl(u)) { try { return new URL(u).host.replace(/^www\./, ''); } catch { return ''; } }
  const s = u.split(':')[0].toLowerCase();
  return { steam: 'Steam client', heroic: 'Heroic', lutris: 'Lutris', roblox: 'Roblox app', 'com.epicgames.launcher': 'Epic Games Launcher' }[s] || s;
}

/** The game's links: the server's list when it has one, else the older single URLs. */
function gameLinks(g) {
  if (Array.isArray(g.links)) return { supported: true, list: g.links.filter((l) => l && typeof l.url === 'string' && LINK_OK.test(l.url.trim())) };
  const list = [];
  if (g.roblox_url) list.push({ kind: 'web', label: 'Open on Roblox', url: g.roblox_url });
  if (g.secondary_url) list.push({ kind: 'web', label: 'Archived original', url: g.secondary_url });
  return { supported: false, list: list.filter((l) => LINK_OK.test(l.url)) };
}

const isMonoUrl = (u) => !u || String(u).includes('/media/mono.svg');
/** Whether a real (not monogram) image exists for a slot. */
function hasRealArt(g, k) {
  const url = localUrl(g[k]);
  if (!url) return false;
  const flag = g[`has_${k}`];
  return flag === undefined ? !isMonoUrl(url) : !!flag && !isMonoUrl(url);
}

/** Store search links (Epic, GOG, Ubisoft) keep their own label; only a real store page becomes "View in store". */
const isSearchLink = (l) => /^search\b/i.test(l.label || '') || /\/search\b|[?&](q|term|keywords?|search)=/i.test(l.url);
/** The one store button: the server's `store_link` when it sends one, else the first store page in the links. */
function storeLink(g, list) {
  const s = g.store_link;
  const l = s && typeof s.url === 'string' && isWebUrl(s.url) && LINK_OK.test(s.url) ? { ...s, search: !!s.search }
    : (() => { const x = list.find((k) => k.kind === 'store' && isWebUrl(k.url) && !isSearchLink(k)) || list.find((k) => /^https:\/\/(www\.)?roblox\.com\/games\/\d+/i.test(k.url)); return x ? { ...x, search: false } : null; })();
  if (!l) return null;
  l.text = l.search ? (l.label || linkWhere(l.url)) : /(^|\.)roblox\.com$/.test(linkWhere(l.url)) ? 'View on Roblox' : 'View in store';
  return l;
}

/** "Developer · Publisher · 2019" from the store's about data. */
function aboutLine(a) {
  const dev = (a.developers || []).filter(Boolean), pub = (a.publishers || []).filter((p) => p && !dev.includes(p));
  const year = a.release_year || String(a.release_date || '').match(/\b(19|20)\d\d\b/)?.[0];
  return joinS(dev.length ? esc(dev.slice(0, 2).join(', ')) : null, pub.length ? esc(pub.slice(0, 2).join(', ')) : null, year || null);
}

function gameDescHTML(a) {
  const text = a && typeof a.short_description === 'string' ? a.short_description.trim() : '';
  const line = a ? aboutLine(a) : '';
  if (!text && !line) return '';
  return `<div class="gh-about">${text ? `<p class="gh-desc" id="gh-desc">${esc(text)}</p><button type="button" class="gh-more" aria-controls="gh-desc" aria-expanded="false" hidden>More</button>` : ''}
    ${line ? `<div class="gh-by">${line}</div>` : ''}</div>`;
}

function gameHeroHTML(g) {
  const banner = hasRealArt(g, 'banner') ? localUrl(g.banner) : null;
  const cover = hasRealArt(g, 'cover') ? localUrl(g.cover) : null;
  const iconUrl = localUrl(g.icon);
  // No real banner: a blurred cover or icon stands in, else a flat surface.
  const fb = !banner && (cover || (iconUrl && !isMonoUrl(iconUrl) ? iconUrl : null));
  const mode = banner ? 'art' : fb ? 'soft' : 'flat';
  const art = banner ? `<img class="gh-img" src="${esc(banner)}" alt="" decoding="async" fetchpriority="high">`
    : fb ? `<img class="gh-img gh-blur" src="${esc(fb)}" alt="" decoding="async">` : '';
  const media = cover ? `<img class="gh-cover" src="${esc(cover)}" alt="" decoding="async" data-fb="${esc(mono(g.name))}">`
    : img(g.icon, 'gh-icon', '', mono(g.name));
  const logo = g.has_logo && localUrl(g.logo);
  const title = logo
    ? `<h1 class="gh-title has-logo" id="g-title"><img class="gh-logo" src="${esc(logo)}" alt="${esc(g.name)}" decoding="async"><span class="vh" aria-hidden="true">${esc(g.name)}</span></h1>`
    : `<h1 class="gh-title" id="g-title">${esc(g.name)}</h1>`;
  const exe = g.exe_path ? String(g.exe_path).split(/[\\/]/).pop() : '';
  const meta = [
    pill(g.launcher),
    g.runner ? `<span class="gh-b" data-tip="Runner">${esc(g.runner)}</span>` : '',
    exe ? `<span class="gh-b mono" title="${esc(g.exe_path)}">${esc(exe)}</span>` : '',
    g.place_ids?.length ? `<span class="gh-b">${g.place_ids.length === 1 ? `Place ${esc(g.place_ids[0])}` : plural(g.place_ids.length, 'place')}</span>` : '',
  ].join('');
  const tags = (g.tags || []).slice(0, 6);
  const { list } = gameLinks(g);
  const primary = list.find((l) => l.primary) || list.find((l) => l.kind === 'play');
  let store = storeLink(g, list);
  if (store && primary && store.url === primary.url) store = null;
  const others = list.filter((l) => l !== primary && l.url !== store?.url).slice(0, store ? 2 : 3);
  const plat = platformOf(g);
  const quiet = (l, label) => `<a class="btn gh-q" ${linkAttrs(l.url)}>${esc(label)}${isWebUrl(l.url) ? icon('ext') : ''}</a>`;
  const acts = [
    primary ? `<a class="btn primary gh-play" ${linkAttrs(primary.url)}>${icon('play')}${esc(primary.label || 'Play')}</a>` : '',
    store ? quiet(store, store.text) : '',
    ...others.map((l) => quiet(l, l.label || linkWhere(l.url))),
    g.kind !== 'rollup' ? `<button type="button" class="btn gh-q" data-w data-goart>Edit artwork</button>` : '',
    plat && plat !== g.launcher ? `<a class="btn gh-q" href="#/platform/${esc(plat)}">${esc(LNAME[plat] || plat)} overview</a>` : '',
  ].join('');
  return `<section class="ghero ${mode}" aria-labelledby="g-title">
    <div class="gh-art" aria-hidden="true">${art}</div>
    <a class="gh-back" href="#/library" onclick="if(history.length>1){history.back();return false}">${icon('back')}Back</a>
    <div class="gh-body">
      <div class="gh-media">${media}</div>
      <div class="gh-main">
        <div class="gh-meta">${meta}</div>
        ${title}
        ${tags.length ? `<div class="gh-tags">${tags.map((t) => `<span>${esc(t)}</span>`).join('')}</div>` : ''}
        ${gameDescHTML(g.about)}
        ${acts ? `<div class="gh-acts">${acts}</div>` : ''}
      </div>
    </div>
  </section>`;
}

/** "About", "Runs on", "Playtime" and "Links" under the stats. */
function gameDetailsHTML(g) {
  const about = gameAboutHTML(g), runs = gameRunsHTML(g), play = gamePlaytimeHTML(g), links = gameLinksHTML(g);
  return `<div class="gdetail section"><div class="gd-main">${about}${runs}</div><div class="gd-side">${play}${links}</div></div>`;
}

const gdRow = (k, v) => (v ? `<div class="gd-row"><dt>${k}</dt><dd>${v}</dd></div>` : '');

function gameAboutHTML(g) {
  const st = g.store || {};
  const identRow = identRowHTML(g);
  const ids = joinS(
    st.steam_appid != null && !identRow ? `Steam app ${esc(st.steam_appid)}` : null,
    st.epic_app ? `Epic ${esc(st.epic_app)}` : null,
    st.heroic_app && st.heroic_app !== st.epic_app ? `Heroic ${esc(st.heroic_app)}` : null,
    st.lutris_slug ? `Lutris ${esc(st.lutris_slug)}` : null,
  );
  const played = g.first_played_label
    ? (g.last_played_label && g.last_played_label !== g.first_played_label ? `${esc(g.first_played_label)} – ${esc(g.last_played_label)}` : esc(g.first_played_label))
    : (g.baseline_secs ? 'Baseline only (before tracking)' : '');
  const tags = g.kind === 'rollup' ? (g.tags || []).map((t) => `<span class="tchip">${esc(t)}</span>`).join('') : tagChips(g.id, g.tags);
  const site = g.about && typeof g.about.website === 'string' && /^https?:\/\//i.test(g.about.website) ? g.about.website : '';
  const rows = [
    identRow,
    gdRow('Genres and tags', tags || '<span class="faint">None</span>'),
    gdRow('Launcher', joinS(esc(LNAME[g.launcher] || g.launcher_label || g.launcher || ''), g.runner ? esc(g.runner) : null)),
    gdRow('Executable', g.exe_path ? `<code class="gd-path">${esc(g.exe_path)}</code>` : ''),
    gdRow('Detected as', g.raw_name && g.raw_name !== g.name ? esc(g.raw_name) : ''),
    gdRow(g.place_ids?.length > 1 ? 'Places' : 'Place', g.place_ids?.length ? g.place_ids.map(esc).join(', ') : (st.roblox_place != null ? esc(st.roblox_place) : '')),
    gdRow('Store IDs', ids),
    gdRow('Website', site ? `<a class="gd-a" ${linkAttrs(site)}>${esc(linkWhere(site))}</a>` : ''),
    gdRow('Played', played),
    gdRow('Merged from', (g.merged_from || []).length ? g.merged_from.map(esc).join(', ') : ''),
  ].join('');
  return `<section class="gd-sec"><h2>About</h2><div class="card gd-card"><dl class="gd-dl">${rows}</dl></div></section>`;
}

const MATCHED_BY = { search: 'matched by name', local: 'from your Steam library', manual: 'set by you' };

/** "Identified as" in About. Hidden on a server without identification, and for Roblox and rollups. */
function identRowHTML(g) {
  if (!('ident' in g) || g.kind === 'rollup' || platformOf(g) === 'roblox') return '';
  const id = g.ident, st = g.store || {};
  const can = g.identifiable !== false;
  const faint = (t) => ` <span class="faint">· ${esc(t)}</span>`;
  let v;
  if (id && id.steam_appid != null) v = joinS(id.name ? esc(id.name) : null, `Steam app ${esc(id.steam_appid)}`) + (MATCHED_BY[id.matched_by] ? faint(MATCHED_BY[id.matched_by]) : '');
  else if (!id && st.steam_appid != null) v = `Steam app ${esc(st.steam_appid)}${faint('from Steam')}`;
  else if (!can) return '';
  else if (id && id.matched_by === 'manual') v = `Not on Steam${faint('set by you')}`;
  else if (id) v = `<span class="faint">No Steam match found${id.at_label ? ` · checked ${esc(id.at_label)}` : ''}</span>`;
  else v = '<span class="faint">Not identified yet</span>';
  return `<div class="gd-row"><dt>Identified as</dt><dd class="gd-id"><span>${v}</span>${can ? `<button type="button" class="btn sm ghost" data-w data-ident="${esc(g.id)}">Change</button>` : ''}</dd></div>`;
}

/** A Steam app ID from "620", a store or community page address, or a steam:// link. */
function parseAppid(s) {
  const t = String(s || '').trim();
  const m = t.match(/^(\d{1,10})$/) || t.match(/(?:store\.steampowered\.com|steamcommunity\.com)\/app\/(\d{1,10})\b/i) || t.match(/^steam:\/\/(?:rungameid|run|store|nav\/games\/details)\/(\d{1,10})\b/i);
  const n = m ? Number(m[1]) : NaN;
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

async function editIdent(id) {
  const g = gameData && gameData.id === id ? gameData : null;
  const cur = g?.ident?.steam_appid;
  const r = await modal({
    title: `Identify ${g?.name || id}`, ok: 'Save',
    body: `<label class="faint" for="id-in">Steam app ID or store page address</label>
      <input class="field id-in" id="id-in" value="${cur != null ? esc(cur) : ''}" placeholder="620 or store.steampowered.com/app/620/" autocomplete="off" spellcheck="false" inputmode="url">
      <div class="aerr" id="id-err" role="alert"></div>
      <div class="id-alt"><button type="button" class="btn sm" data-idc="none">Not on Steam</button><button type="button" class="btn sm ghost" data-idc="clear">Clear</button>
        <span class="faint">Clear lets pb-track identify it again on its own.</span></div>`,
    onOpen: (box) => box.addEventListener('click', (e) => {
      const b = e.target.closest('[data-idc]');
      if (!b) return;
      box.dataset.choice = b.dataset.idc;
      $('[data-m="1"]', box).click();
    }),
    validate: (box) => {
      if (box.dataset.choice) return true;
      const ok = parseAppid($('#id-in', box).value) != null;
      $('#id-in', box).setAttribute('aria-invalid', ok ? 'false' : 'true');
      $('#id-err', box).textContent = ok ? '' : 'Enter a number like 620, or paste a store.steampowered.com/app/… address.';
      if (!ok) $('#id-in', box).focus();
      return ok;
    },
    collect: (box) => box.dataset.choice || parseAppid($('#id-in', box).value),
  });
  if (!r) return;
  // Server bodies: an appid, null for "not on Steam", or {clear: true} to go back to automatic.
  const body = r === 'clear' ? { clear: true } : { steam_appid: r === 'none' ? null : r };
  try {
    const res = await post(`/api/games/${encodeURIComponent(id)}/ident`, body);
    const n = res.ident;
    const msg = r === 'clear' ? 'Identification cleared' : r === 'none' ? 'Marked as not on Steam' : `Identified as ${n?.name || `Steam app ${r}`}`;
    if (res.op_id == null) toast(msg); else toastUndo(msg, res.op_id);
    afterMutation();
  } catch (e) { toast(e.status === 404 ? 'Identifying games needs a newer pb-track server.' : e.message, true); }
}

/** Runtimes, drivers and kernels the game ran on, with session counts. */
function gameRunsHTML(g) {
  let env = g.env;
  if (!env && g.perf?.env_groups?.length) {
    // Older server: count what the performance groups know.
    const tally = (k) => { const m = new Map(); g.perf.env_groups.forEach((e) => { if (e[k]) m.set(e[k], (m.get(e[k]) || 0) + (e.sessions || 0)); }); return [...m].map(([name, sessions]) => ({ name, sessions })).sort((a, b) => b.sessions - a.sessions); };
    env = { runtimes: tally('runtime'), drivers: tally('driver'), kernels: [], gpu: null };
  }
  if (!env) return '';
  const list = (xs) => (xs || []).filter((x) => x && x.name);
  const groups = [['Runtime', list(env.runtimes)], ['GPU driver', list(env.drivers)], ['Kernel', list(env.kernels)]].filter(([, xs]) => xs.length);
  if (!groups.length && !env.gpu) return '';
  const max = Math.max(1, ...groups.flatMap(([, xs]) => xs.map((x) => x.sessions || 0)));
  const body = groups.map(([k, xs]) => `<div class="gd-row"><dt>${k}</dt><dd><ul class="gd-env">${xs.slice(0, 5).map((x) => `<li><span class="n">${esc(x.name)}</span><span class="bar" aria-hidden="true"><i style="width:${Math.max(3, ((x.sessions || 0) / max) * 100)}%"></i></span><span class="c">${plural(x.sessions || 0, 'session')}</span></li>`).join('')}</ul></dd></div>`).join('')
    + gdRow('GPU', env.gpu ? esc(env.gpu) : '');
  return `<section class="gd-sec"><h2>Runs on</h2><div class="card gd-card"><dl class="gd-dl">${body}</dl></div></section>`;
}

/** Tracked (live / rebuilt from logs) vs historical baseline, as one bar. */
function gamePlaytimeHTML(g) {
  const sp = g.split || { tracked_secs: g.tracked_secs || 0, baseline_secs: g.baseline_secs || 0, live_secs: null, backfill_secs: null };
  const tracked = sp.tracked_secs || 0, base = sp.baseline_secs || 0;
  const total = tracked + base;
  const hasParts = sp.live_secs != null && sp.backfill_secs != null && (sp.live_secs + sp.backfill_secs) > 0;
  const parts = (hasParts
    ? [['live', 'Recorded live', sp.live_secs], ['logs', platformOf(g) === 'roblox' ? 'Rebuilt from Sober logs' : 'Rebuilt from logs', sp.backfill_secs]]
    : [['live', 'Tracked', tracked]]).concat([['base', 'Baseline (before tracking)', base]]).filter(([, , s]) => s > 0);
  const pc = (s) => (total ? (s / total) * 100 : 0);
  const body = total
    ? `<div class="gd-total"><b>${hrsSplit(total)}</b><span class="faint">in total</span></div>
      <div class="gd-split" role="img" aria-label="${esc(parts.map(([, l, s]) => `${l} ${hrs(s)}`).join(', '))}">${parts.map(([k, , s]) => `<i class="p-${k}" style="width:${pc(s)}%"></i>`).join('')}</div>
      <ul class="gd-legend">${parts.map(([k, l, s]) => `<li><i class="p-${k}" aria-hidden="true"></i><span>${esc(l)}</span><b>${esc(hrs(s))}</b><span class="faint">${pct0(pc(s))}</span></li>`).join('')}</ul>`
    : '<p class="faint gd-none">No playtime yet.</p>';
  return `<section class="gd-sec"><h2>Playtime</h2><div class="card gd-card">${body}</div></section>`;
}

function gameLinksHTML(g) {
  const { supported, list } = gameLinks(g);
  if (!list.length && (!supported || RO())) return '';
  const edit = supported && g.kind !== 'rollup' ? `<button type="button" class="btn sm ghost" data-w data-editlinks="${esc(g.id)}">${list.length ? 'Edit' : 'Add links'}</button>` : '';
  const body = list.length
    ? `<ul class="gd-links">${list.map((l) => `<li><a ${linkAttrs(l.url)}><span class="l">${esc(l.label || linkWhere(l.url))}</span><span class="u">${esc(linkWhere(l.url))}${l.kind === 'custom' ? ' · added by you' : ''}</span>${isWebUrl(l.url) ? icon('ext') : ''}</a></li>`).join('')}</ul>`
    : '<p class="faint gd-none">No links yet. Add a wiki, mod page or launcher shortcut.</p>';
  return `<section class="gd-sec" id="g-links"><div class="gd-h"><h2>Links</h2>${edit}</div><div class="card gd-card">${body}</div></section>`;
}

const linkRowHTML = (l = {}) => `<div class="lk-row"><input class="field" data-lk="label" maxlength="40" placeholder="Label" value="${esc(l.label || '')}" aria-label="Link label">
  <input class="field" data-lk="url" maxlength="500" placeholder="https://… or steam://…" value="${esc(l.url || '')}" aria-label="Link address" autocomplete="off" spellcheck="false">
  <button type="button" class="btn icon sm ghost" data-lk-del aria-label="Remove this link">${icon('trash')}</button></div>`;

async function editLinks(id) {
  const g = gameData && gameData.id === id ? gameData : null;
  const cur = (g?.links_custom || []).filter((l) => l && l.url);
  const rows = (box) => $$('.lk-row', box).map((r) => ({ label: $('[data-lk="label"]', r).value.trim(), url: $('[data-lk="url"]', r).value.trim() })).filter((l) => l.label || l.url);
  const links = await modal({
    title: `Links for ${g?.name || id}`, ok: 'Save', wide: true,
    body: `<p class="faint">Your links show first. Launcher and store links pb-track finds itself stay as they are. Allowed: https, http, steam, heroic, lutris, roblox and Epic launcher links. Up to 8.</p>
      <div id="lk-rows">${(cur.length ? cur : [{}]).map(linkRowHTML).join('')}</div>
      <button type="button" class="btn sm" id="lk-add">Add another</button><div class="aerr" id="lk-err" role="alert"></div>`,
    onOpen: (box) => {
      box.addEventListener('click', (e) => {
        if (e.target.closest('#lk-add')) {
          const wrap = $('#lk-rows', box);
          if ($$('.lk-row', box).length >= 8) { $('#lk-err', box).textContent = 'Up to 8 links.'; return; }
          wrap.insertAdjacentHTML('beforeend', linkRowHTML());
          $$('.lk-row [data-lk="label"]', box).pop().focus();
        }
        const d = e.target.closest('[data-lk-del]');
        if (d) { const r = d.closest('.lk-row'); if ($$('.lk-row', box).length > 1) r.remove(); else $$('input', r).forEach((x) => { x.value = ''; }); }
      });
    },
    validate: (box) => {
      $$('[aria-invalid]', box).forEach((x) => x.removeAttribute('aria-invalid'));
      let bad = null;
      $$('.lk-row', box).forEach((r) => {
        const u = $('[data-lk="url"]', r), l = $('[data-lk="label"]', r);
        if (!u.value.trim() && !l.value.trim()) return;
        if (!LINK_OK.test(u.value.trim())) { u.setAttribute('aria-invalid', 'true'); bad = bad || u; }
      });
      $('#lk-err', box).textContent = bad ? 'Check the highlighted address: it must start with https://, http://, steam://, heroic://, lutris:, roblox:// or com.epicgames.launcher://.' : '';
      bad?.focus();
      return !bad;
    },
    collect: (box) => rows(box).map((l) => ({ label: (l.label || linkWhere(l.url)).slice(0, 40), url: l.url })),
  });
  if (!links) return;
  try {
    const r = await post(`/api/games/${encodeURIComponent(id)}/links`, { links });
    // op_id is null when nothing changed: nothing to undo.
    if (r.op_id == null) toast('Links unchanged');
    else toastUndo(links.length ? `Saved ${plural(links.length, 'link')}` : 'Links removed', r.op_id);
    afterMutation();
  } catch (e) { toast(e.status === 404 ? 'Links need a newer pb-track server.' : e.message, true); }
}

document.addEventListener('click', (e) => {
  const l = e.target.closest('[data-editlinks]');
  if (l) { e.preventDefault(); editLinks(l.dataset.editlinks); return; }
  const idb = e.target.closest('[data-ident]');
  if (idb) { editIdent(idb.dataset.ident); return; }
  const more = e.target.closest('.gh-more');
  if (more) {
    const d = $('#gh-desc');
    const open = !d.classList.contains('open');
    d.classList.toggle('open', open);
    more.setAttribute('aria-expanded', String(open));
    more.textContent = open ? 'Less' : 'More';
    return;
  }
  if (e.target.closest('[data-goart]')) {
    const sec = $('#art-sec');
    if (!sec) return;
    sec.scrollIntoView({ behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth', block: 'start' });
    const h = $('h2', sec);
    if (h) { h.tabIndex = -1; h.focus({ preventScroll: true }); }
  }
});

// A hero image that fails to load leaves a flat header; a broken logo falls back to the name.
document.addEventListener('error', (e) => {
  const el = e.target;
  if (el.tagName !== 'IMG') return;
  if (el.classList.contains('gh-img')) { const h = el.closest('.ghero'); h?.classList.remove('art', 'soft'); h?.classList.add('flat'); el.remove(); }
  else if (el.classList.contains('gh-logo')) { const h = el.closest('.gh-title'); if (h) { h.classList.remove('has-logo'); h.textContent = el.alt; } }
}, true);
afterRender.game = (id) => {
  if (gameData && gameData.kind !== 'rollup') loadArtPanel(gameData);
  drawSessBar();
  const desc = $('#gh-desc');
  if (desc && desc.scrollHeight > desc.clientHeight + 2) $('.gh-more').hidden = false;
  const gb = $('#game-graph');
  if (gb) {
    const sel = $('#game-graph-pick');
    openPerfIn(gb, sel.value);
    sel.addEventListener('change', () => { gb._t = null; openPerfIn(gb, sel.value); });
  }
  $('#srv-track')?.addEventListener('change', async (e) => {
    const c = e.currentTarget;
    try {
      await post('/api/games/servers', { id: c.dataset.id, track: c.checked });
      toast(c.checked ? 'Server tracking on for this game' : 'Server tracking off for this game');
    } catch (err) { toast(err.message, true); c.checked = !c.checked; }
  });
};

/** Servers / matches a game was played on, plus the per-game opt-out. */
function gameServersHTML(g) {
  const list = g.servers || [];
  const toggle = `<label class="toggle" data-w><input type="checkbox" id="srv-track" data-id="${esc(g.id)}" ${g.track_servers !== false ? 'checked' : ''}><span class="sw"></span>Track servers</label>`;
  if (!list.length) {
    // Only offer the switch where it matters: games that can have servers.
    return g.kind === 'app' ? `<div class="section"><div class="section-head"><h2>Servers</h2>${toggle}</div>
      <div class="card"><div class="empty"><b>No servers yet</b>Multiplayer servers and matches show up here while you play.</div></div></div>` : '';
  }
  const total = list.reduce((a, x) => a + x.total_secs, 0);
  const rows = list.map((x) => `<tr><td><div class="srv-name">${esc(x.label)}</div><div class="faint" style="font-size:11.5px">${esc(x.kind === 'socket' ? 'from network connections' : x.kind === 'source' ? 'from console.log' : 'from latest.log')}</div></td>
    <td class="r">${esc(hrs(x.total_secs))}</td><td class="r"><div class="share"><i style="width:${total ? Math.max(2, (x.total_secs / total) * 100) : 0}%"></i></div></td>
    <td class="r">${nf.format(x.visits)}</td><td>${esc(x.last_played_label)}</td>${M('avg_fps') ? `<td class="r">${fmtFps(x.avg_fps)}</td>` : ''}</tr>`).join('');
  return `<div class="section"><div class="section-head"><h2>Servers</h2><div style="display:flex;gap:14px;align-items:center"><span class="hint">${list.length} server${list.length === 1 ? '' : 's'} · ${esc(hrs(total))} on servers</span>${toggle}</div></div>
    <div class="card" style="overflow:auto"><table class="tbl srvtbl"><thead><tr><th>Server</th><th class="r">Time</th><th class="r">Share</th><th class="r">Visits</th><th>Last played</th>${M('avg_fps') ? '<th class="r">Avg FPS</th>' : ''}</tr></thead><tbody>${rows}</tbody></table></div></div>`;
}

/** Delta badge: green when the change is good for the player. */
function deltaBadge(pct, higherIsBetter, label) {
  if (pct == null) return '';
  const good = higherIsBetter ? pct >= 0 : pct <= 0;
  const flat = Math.abs(pct) < 1;
  return `<span class="delta ${flat ? 'flat' : good ? 'up' : 'down'}">${Math.round(pct) > 0 ? '+' : ''}${Math.round(pct)}% ${esc(label)}</span>`;
}

/** Lifetime FPS, hardware averages/peaks and the baseline-vs-recent comparison. */
function gamePerfHTML(pf) {
  if (!pf || !pf.sessions_with_perf) return '';
  const L = pf.lifetime;
  const st = (key, k, v, s) => (M(key) ? `<div class="pst"><span class="k">${k}</span><span class="v">${v}</span>${s ? `<span class="s">${s}</span>` : ''}</div>` : '');
  const fps = st('avg_fps', 'Avg FPS', fmtFps(L.avg_fps)) + st('median_fps', 'Mid (median)', fmtFps(L.median_fps)) + st('high_fps', 'High (p99)', fmtFps(L.high_fps))
    + st('p1_low', '1% low', fmtFps(L.p1_low_fps)) + st('p01_low', '0.1% low', fmtFps(L.p01_low_fps))
    + st('frametime', 'Frame time', fmtMs(L.frametime_avg_ms), L.frametime_p99_ms != null ? `p99 ${fmtMs(L.frametime_p99_ms)}` : '');
  const hwRow = (key, label, avg, peak, f) => (M(key) && (avg != null || peak != null) ? `<tr><td>${label}</td><td class="r">${f(avg) ?? '—'}</td><td class="r">${f(peak) ?? '—'}</td></tr>` : '');
  const pct = (x) => (x == null ? null : fmtPct(x));
  const mb = (x) => (x == null ? null : fmtMB(x));
  const hw = hwRow('cpu_pct', 'CPU load (game)', L.avg_cpu_pct, L.peak_cpu_pct, pct) + hwRow('cpu_mhz', 'CPU clock', L.avg_cpu_mhz, L.peak_cpu_mhz, fmtMHz)
    + hwRow('cpu_temp', 'CPU temperature', L.avg_cpu_temp, L.peak_cpu_temp, fmtC) + hwRow('cpu_power', 'CPU power', L.avg_cpu_w, L.peak_cpu_w, fmtW)
    + hwRow('gpu_pct', 'GPU load', L.avg_gpu_pct, L.peak_gpu_pct, pct) + hwRow('gpu_mhz', 'GPU core clock', L.avg_gpu_mhz, L.peak_gpu_mhz, fmtMHz)
    + hwRow('gpu_mhz', 'GPU memory clock', L.avg_gpu_mem_mhz, L.peak_gpu_mem_mhz, fmtMHz) + hwRow('gpu_temp', 'GPU temperature', L.avg_gpu_temp, L.peak_gpu_temp, fmtC)
    + hwRow('gpu_power', 'GPU power', L.avg_gpu_w, L.peak_gpu_w, fmtW) + hwRow('game_ram', 'Game RAM', L.avg_ram_mb, L.peak_ram_mb, mb)
    + hwRow('sys_ram', 'System RAM', L.avg_sys_ram_pct, L.peak_sys_ram_pct, pct) + hwRow('vram', 'VRAM', L.avg_vram_mb, L.peak_vram_mb, mb);
  const d = pf.delta;
  let deltaHTML = '';
  if (d && M('patch_badges')) {
    const what = d.by_env ? (d.changed.length ? d.changed.map(esc).join(' · ') : 'setup changed') : `last ${d.recent.sessions} vs previous ${d.baseline.sessions} sessions`;
    deltaHTML = `<div class="delta-row"><div class="delta-badges">${M('avg_fps') ? deltaBadge(d.delta_pct.avg_fps, true, 'avg FPS') : ''}${M('p1_low') ? deltaBadge(d.delta_pct.p1_low_fps, true, '1% low') : ''}${M('frametime') ? deltaBadge(d.delta_pct.frametime_avg_ms, false, 'frame time') : ''}</div>
      <div class="faint">${what}: ${fmtFps(d.baseline.avg_fps)} → <b class="muted">${fmtFps(d.recent.avg_fps)}</b> avg FPS</div></div>`;
  }
  const groups = M('patch_badges') && pf.env_groups.length ? `<table class="tbl envtbl"><thead><tr><th>GPU driver</th><th>Runtime</th><th class="r">Sessions</th><th class="r">Avg FPS</th><th class="r">1% low</th><th>Used</th></tr></thead><tbody>${pf.env_groups.map((e) => `<tr><td>${esc(e.driver)}</td><td>${esc(e.runtime)}</td><td class="r">${e.sessions}</td><td class="r">${fmtFps(e.avg_fps)}</td><td class="r">${fmtFps(e.p1_low_fps)}</td><td class="faint">${esc(e.first === e.last ? e.first : `${e.first} – ${e.last}`)}</td></tr>`).join('')}</tbody></table>` : '';
  return `<div class="section"><div class="section-head"><h2>Performance</h2><span class="hint">${pf.sessions_with_perf} session${pf.sessions_with_perf === 1 ? '' : 's'} with telemetry</span></div>
    <div class="card gperf">${fps ? `<div class="perf-stats" style="${balCols((fps.match(/class="pst"/g) || []).length, 110, 0)}">${fps}</div>` : ''}${deltaHTML}
      ${hw ? `<table class="tbl hwtbl"><thead><tr><th>Hardware</th><th class="r">Average</th><th class="r">Peak</th></tr></thead><tbody>${hw}</tbody></table>` : ''}
      ${groups}</div></div>`;
}

function envTags(e) {
  if (!e || !M('patch_badges')) return '';
  const t = [];
  if (e.gpu_driver) t.push(`<span class="tag env" data-tip="GPU driver">${esc(e.gpu_driver)}</span>`);
  if (e.runtime && e.runtime !== 'native') t.push(`<span class="tag env" data-tip="Runtime">${esc(e.runtime)}</span>`);
  if (e.kernel) t.push(`<span class="tag env" data-tip="Kernel">${esc(e.kernel.replace(/-.*$/, ''))}</span>`);
  return t.join('');
}

// ---------- sessions ----------
let sessState = { offset: 0, list: [], total: 0, total_secs: 0 };
let gamesCache = null;

async function allGames() {
  if (!gamesCache) gamesCache = (await api('/api/games?rollup=0&baseline=1&hidden=0')).games;
  return gamesCache;
}

function sessFilters() { return prefs.get('sessF', { game: '', launcher: '', from: '', to: '' }); }

async function fetchSessions(reset) {
  const f = sessFilters();
  if (reset) sessState = { offset: 0, list: [], total: 0, total_secs: 0 };
  const q = new URLSearchParams({ ...f, offset: sessState.offset, limit: UI('sessions_page', 150) });
  const r = await api('/api/sessions?' + q);
  sessState.list.push(...r.sessions);
  sessState.total = r.total;
  sessState.total_secs = r.total_secs;
  sessState.offset += r.sessions.length;
}

/** One expandable card per session. The whole card opens
 *  its graph; the name links to the game and the actions stay on the right. */
function sessionCard(s) {
  // Three facts at most: when, how long, and FPS.
  const fps = M('avg_fps') && s.perf?.avg_fps != null
    ? `<b>${fmtFps(s.perf.avg_fps)}</b> avg FPS${M('p1_low') && s.perf.p1_low_fps != null ? ` <span class="faint">/ ${fmtFps(s.perf.p1_low_fps)} 1% low</span>` : ''}`
    : null;
  const meta = joinS(
    `${esc(s.when_label || s.date_label)} – ${esc(s.end_clock || '')}${sessDaysOver(s) ? `<span class="faint" data-tip="Continues past midnight"> +${sessDaysOver(s)}</span>` : ''}`,
    esc(dur(s.duration_secs)),
    fps,
  );
  const acts = s.open ? '' : `<button class="btn icon sm ghost" data-w data-split="${esc(s.id)}" data-tip="Split this session">${icon('scissors')}</button><button class="btn icon sm ghost danger" data-w data-del="${esc(s.id)}" data-tip="Delete this session">${icon('trash')}</button>`;
  return `<div class="srow xcard" data-sid="${esc(s.id)}" tabindex="0" role="button" aria-label="Performance of ${esc(s.game)}">
    ${sessIcon(s)}
    <div class="what"><div class="n"><a href="${gameHref(s.game_id)}">${esc(s.game)}</a>${s.instance ? ` <span class="faint">· ${esc(s.instance)}</span>` : ''}</div>
      <div class="d">${meta}</div>${serverChips(s.servers)}</div>
    <div class="tags">${envTags(s.env)}${s.open ? '<span class="live-badge">Live</span>' : ''}${s.source === 'backfill' ? '<span class="tag" data-tip="Rebuilt from Sober logs">from logs</span>' : ''}</div>
    <div class="acts">${acts}<button class="btn icon sm ghost chev" data-perf="${esc(s.id)}" aria-expanded="false" data-tip="Performance graph">${icon('chev')}</button></div>
  </div>`;
}

function sessionRow(s) {
  return sessionCard(s);
}

/** "on play.example.org 1h 02m · other.net 12m" under a session. */
function serverChips(list) {
  if (!list || !list.length) return '';
  const shown = list.slice(0, 3).map((x) => `<span class="srv-chip${x.open ? ' live' : ''}" data-tip="${esc(x.time_range)}">${esc(x.label)} <span class="faint">${esc(dur(x.duration_secs))}</span></span>`).join('');
  return `<div class="srv-chips"><span class="faint">on</span>${shown}${list.length > 3 ? `<span class="faint">+${list.length - 3} more</span>` : ''}</div>`;
}

/** Seconds into its local start day a session began ("YYYY-MM-DD HH:MM" + the epoch's seconds). */
function sessStartSod(s) {
  const [h, mi] = (s.start_local || '').slice(11, 16).split(':').map(Number);
  return (h * 3600 + mi * 60 + (s.start % 60 || 0)) || 0;
}
/** Local midnights a session runs past (0 for most). */
const sessDaysOver = (s) => Math.floor((sessStartSod(s) + s.duration_secs) / 86400);

/** Local day key `n` days after "YYYY-MM-DD". */
function dayAfter(day, n) {
  const [y, m, d] = day.split('-').map(Number);
  return new Date(Date.UTC(y, m - 1, d + n)).toISOString().slice(0, 10);
}

function sessionGroups(list) {
  const groups = [];
  // Each card stays under its start day, but a day's total only counts the part
  // played on that day (split at local midnight, like Statistics).
  const perDay = new Map();
  const add = (day, secs) => perDay.set(day, (perDay.get(day) || 0) + secs);
  for (const s of list) {
    const day = s.start_local.slice(0, 10);
    let g = groups[groups.length - 1];
    if (!g || g.day !== day) { g = { day, items: [] }; groups.push(g); }
    g.items.push(s);
    let left = s.duration_secs, room = 86400 - sessStartSod(s), n = 0;
    while (left > 0) { const part = Math.min(left, room); add(dayAfter(day, n), part); left -= part; room = 86400; n++; }
  }
  for (const g of groups) g.secs = perDay.get(g.day) || 0;
  return groups.map((g) => {
    const [y, m, d] = g.day.split('-').map(Number);
    const dt = new Date(y, m - 1, d);
    const label = dt.toLocaleDateString('en-US', { weekday: 'long', month: 'long', day: 'numeric', year: y !== new Date().getFullYear() ? 'numeric' : undefined });
    return `<div class="day-group"><h4><span>${esc(label)}</span><span>${esc(dur(g.secs))}</span></h4><div class="card slist">${g.items.map(sessionRow).join('')}</div></div>`;
  }).join('');
}

async function viewSessions() {
  const f = sessFilters();
  const [games] = await Promise.all([allGames(), fetchSessions(true)]);
  const gopts = `<option value="">All games</option><option value="roblox" ${f.game === 'roblox' ? 'selected' : ''}>All Roblox experiences</option>` +
    [...games].filter((g) => g.kind !== 'rollup').sort((a, b) => a.name.localeCompare(b.name)).map((g) => `<option value="${esc(g.id)}" ${g.id === f.game ? 'selected' : ''}>${esc(g.name)}</option>`).join('');
  const srcs = ['', 'minecraft', ...LORDER.filter((l) => l !== 'modrinth' && l !== 'prism')];
  const lopts = srcs.map((l) => `<option value="${l}" ${l === f.launcher ? 'selected' : ''}>${l ? LNAME[l] : 'All sources'}</option>`).join('');
  return `<div class="page-head"><div><h1>Sessions</h1><div class="sub" id="sess-sub"></div></div>
      <div class="export-row">${selModeBtn()}</div></div>
    <div class="filters">
      <select class="field" id="f-game">${gopts}</select>
      <select class="field" id="f-launcher">${lopts}</select>
      <input class="field" type="date" id="f-from" value="${esc(f.from)}" title="From">
      <input class="field" type="date" id="f-to" value="${esc(f.to)}" title="To">
      <button class="btn ghost" id="f-clear">Clear</button>
    </div>
    <div id="sess-body"></div>
    <div class="bulkbar" id="sess-bar"></div>`;
}

function drawSessions() {
  $('#sess-sub').textContent = `${nf.format(sessState.total)} sessions · ${dur(sessState.total_secs)} · 24-hour local time`;
  const more = sessState.offset < sessState.total ? `<div style="text-align:center;margin-top:16px"><button class="btn" id="sess-more">Load more (${nf.format(sessState.total - sessState.offset)} left)</button></div>` : '';
  $('#sess-body').innerHTML = sessState.list.length ? sessionGroups(sessState.list) + more : '<div class="card empty" style="margin-top:18px"><b>No sessions match</b>Try clearing the filters.</div>';
  drawSessBar();
}

afterRender.sessions = () => {
  drawSessions();
  const apply = async () => {
    prefs.set('sessF', { game: $('#f-game').value, launcher: $('#f-launcher').value, from: $('#f-from').value, to: $('#f-to').value });
    await fetchSessions(true);
    drawSessions();
  };
  ['#f-game', '#f-launcher', '#f-from', '#f-to'].forEach((s) => $(s).addEventListener('change', apply));
  $('#f-clear').addEventListener('click', () => { prefs.set('sessF', { game: '', launcher: '', from: '', to: '' }); render(); });
  $('#sess-body').addEventListener('click', async (e) => {
    const b = e.target.closest('#sess-more');
    if (!b || b.disabled) return;
    b.disabled = true;
    try { await fetchSessions(false); drawSessions(); } catch (err) { toast(err.message, true); b.disabled = false; }
  });
};

// Session row actions (Sessions page and game pages): one listener on the
// document, installed once. Per-render listeners on long-lived elements piled
// up, so a single click toggled a graph open and straight shut again.
document.addEventListener('click', async (e) => {
  const pb = e.target.closest('[data-perf]');
  if (pb) { e.preventDefault(); togglePerf(pb.closest('.srow'), pb.dataset.perf, pb); return; }
  // Select mode: a click on a session (not a link or button) ticks it instead.
  if (document.body.classList.contains('sselect')) {
    const row = e.target.closest('.srow');
    if (row && !e.target.closest('a, button, select')) {
      const cb = row.querySelector('[data-ssel]');
      if (cb) { if (e.target !== cb) cb.checked = !cb.checked; sessTick(cb, e.shiftKey); }
      return;
    }
  }
  // A click anywhere else on a session card (not a link or button) opens its graph.
  const card = e.target.closest('.xcard');
  if (card && !e.target.closest('a, button, input, select')) {
    const b = card.querySelector('[data-perf]');
    if (b) togglePerf(card, b.dataset.perf, b);
    return;
  }
  const d = e.target.closest('[data-del]');
  if (d) {
    if (d.disabled || !confirm('Delete this session? This can’t be undone (but backups are kept weekly).')) return;
    d.disabled = true;
    try { await api(`/api/sessions/${encodeURIComponent(d.dataset.del)}`, { method: 'DELETE' }); perfForget(d.dataset.del); toast('Session deleted'); render(); } catch (err) { toast(err.message, true); d.disabled = false; }
    return;
  }
  const s = e.target.closest('[data-split]');
  if (s && !s.disabled) {
    const at = prompt('Split at what local time? (24-hour HH:MM)');
    if (!at) return;
    s.disabled = true;
    try { await post(`/api/sessions/${encodeURIComponent(s.dataset.split)}/split`, { at }); perfForget(); toast('Session split in two'); render(); } catch (err) { toast(err.message, true); s.disabled = false; }
  }
});

// ---------- session select mode & bulk actions ----------
const sessSel = new Set();
let sessLast = null;

/** The session's icon; in select mode a checkbox sits on top of it. */
function sessIcon(s) {
  const box = s.open ? '' : `<input type="checkbox" class="ssel" data-ssel="${esc(s.id)}" ${sessSel.has(s.id) ? 'checked' : ''} aria-label="Select session: ${esc(s.game)}, ${esc(s.when_label || s.date_label || '')}">`;
  return `<span class="sico">${img(s.icon, 'icon-img', '', mono(s.game))}${box}</span>`;
}

const selModeBtn = () => `<button type="button" class="btn" data-w data-selmode aria-pressed="${document.body.classList.contains('sselect')}">${icon('check')}<span>${document.body.classList.contains('sselect') ? 'Done' : 'Select'}</span></button>`;

/** Every session currently drawn, by id (Sessions page, game page, platform page). */
function sessLookup(id) {
  const pools = [sessState.list, gameData?.session_list, platData?.recent];
  for (const p of pools) { const s = (p || []).find((x) => x.id === id); if (s) return s; }
  return null;
}
const sessKind = (s) => (String(s.game_id || '').startsWith('rbx:') || s.launcher === 'roblox' ? 'roblox' : 'app');

/** A checkbox changed: update the selection (shift = the whole range since the last one). */
function sessTick(cb, shift) {
  const id = cb.dataset.ssel;
  const all = $$('[data-ssel]');
  if (shift && sessLast && sessLast !== id) {
    const a = all.findIndex((x) => x.dataset.ssel === sessLast), b = all.findIndex((x) => x.dataset.ssel === id);
    if (a >= 0 && b >= 0) all.slice(Math.min(a, b), Math.max(a, b) + 1).forEach((x) => { x.checked = cb.checked; });
  }
  sessLast = id;
  all.forEach((x) => { if (x.checked) sessSel.add(x.dataset.ssel); else sessSel.delete(x.dataset.ssel); x.closest('.srow')?.classList.toggle('picked', x.checked); });
  drawSessBar();
}

function setSelMode(on) {
  document.body.classList.toggle('sselect', on);
  if (!on) { sessSel.clear(); $$('[data-ssel]').forEach((x) => { x.checked = false; x.closest('.srow')?.classList.remove('picked'); }); }
  $$('[data-selmode]').forEach((b) => { b.setAttribute('aria-pressed', String(on)); b.querySelector('span').textContent = on ? 'Done' : 'Select'; });
  drawSessBar();
}

function drawSessBar() {
  const bar = $('#sess-bar');
  if (!bar) return;
  if (!document.body.classList.contains('sselect') || RO()) { bar.innerHTML = ''; bar.classList.remove('on'); return; }
  const list = [...sessSel].map(sessLookup).filter(Boolean);
  const n = list.length;
  const games = new Set(list.map((s) => s.game_id));
  const kinds = new Set(list.map(sessKind));
  const secs = list.reduce((a, s) => a + (s.duration_secs || 0), 0);
  const mergeWhy = n < 2 ? 'Pick at least two sessions' : games.size > 1 ? 'Merge only combines sessions of one game' : '';
  const moveWhy = !n ? 'Pick sessions first' : kinds.size > 1 ? 'Pick only app sessions or only Roblox sessions' : '';
  const btn = (a, label, ic, why = '', cls = '') => `<span ${why ? `data-tip="${esc(why)}"` : ''}><button type="button" class="btn sm ${cls}" data-sbulk="${a}" ${why ? 'disabled' : ''}>${icon(ic)}${label}</button></span>`;
  bar.classList.add('on');
  bar.innerHTML = `<div class="bb-in" role="toolbar" aria-label="Selected sessions"><b>${n ? plural(n, 'session') + ' selected' : 'Select sessions'}</b>${n ? `<span class="faint">${esc(dur(secs))}</span>` : '<span class="faint">click cards, shift-click for a range</span>'}<span class="grow"></span>
    ${btn('delete', 'Delete', 'trash', n ? '' : 'Pick sessions first', 'danger')}${btn('reassign', 'Reassign to game…', 'arrow', moveWhy)}${btn('merge', 'Merge', 'merge', mergeWhy)}
    <button type="button" class="btn sm ghost" data-selmode>Done</button></div>`;
}

/** Game picker for "Reassign to…" and "Merge into…": a filter box over a list. */
async function pickGame(title, games, ok = 'Continue') {
  if (!games.length) { toast('No other game to pick', true); return null; }
  const opts = games.map((g) => `<option value="${esc(g.id)}">${esc(g.name)}${g.total_secs != null ? ` · ${esc(hrs(g.total_secs))}` : ''}</option>`).join('');
  return modal({
    title, ok,
    body: `<label class="mlabel">Filter<input class="field" type="search" id="pick-q" placeholder="Type to filter…" autocomplete="off"></label>
      <label class="mlabel">Game<select class="field" id="pick-g" size="8">${opts}</select></label>`,
    onOpen: (box) => {
      const sel = $('#pick-g', box);
      sel.selectedIndex = 0;
      $('#pick-q', box).addEventListener('input', (e) => {
        const q = e.target.value.toLowerCase();
        let first = null;
        [...sel.options].forEach((o) => { o.hidden = !!q && !o.text.toLowerCase().includes(q); if (!o.hidden && !first) first = o; });
        if (first && sel.selectedOptions[0]?.hidden !== false) first.selected = true;
      });
      sel.addEventListener('dblclick', () => $('[data-m="1"]', box).click());
    },
    validate: (box) => !!$('#pick-g', box).value,
    collect: (box) => $('#pick-g', box).value,
  });
}

async function sessBulk(action) {
  const ids = [...sessSel];
  const list = ids.map(sessLookup).filter(Boolean);
  if (!ids.length) return;
  const body = { action, ids };
  if (action === 'reassign') {
    const kind = sessKind(list[0] || {});
    const own = new Set(list.map((s) => s.game_id));
    const games = (await allGames().catch(() => [])).filter((g) => g.kind !== 'rollup' && (kind === 'roblox' ? g.kind === 'roblox' : g.kind !== 'roblox') && !(own.size === 1 && own.has(g.id)))
      .sort((a, b) => a.name.localeCompare(b.name));
    const into = await pickGame(`Reassign ${plural(ids.length, 'session')} to…`, games);
    if (!into) return;
    body.into_game = into;
  }
  const title = { delete: `Delete ${plural(ids.length, 'session')}?`, reassign: `Reassign ${plural(ids.length, 'session')}`, merge: `Merge ${plural(ids.length, 'session')} into one` }[action];
  const verb = { delete: 'Delete', reassign: 'Reassign', merge: 'Merge' }[action];
  await previewApply('/api/sessions/bulk', body, { title, verb, danger: action === 'delete', done: () => { sessSel.clear(); afterMutation(); } });
}

document.addEventListener('click', (e) => {
  const m = e.target.closest('[data-selmode]');
  if (m) { e.preventDefault(); setSelMode(!document.body.classList.contains('sselect')); return; }
  const b = e.target.closest('[data-sbulk]');
  if (b && !b.disabled) sessBulk(b.dataset.sbulk);
});

// ---------- session telemetry ----------
// `axis` groups series that share a scale; `agg` is how neighbouring buckets
// combine when a long session is thinned out; `pu` series show in Poweruser mode.
const SERIES_ALL = [
  { k: 'fps', label: 'FPS', color: 'var(--series-fps)', axis: 'fps', fmt: fmtFps, m: 'live_fps' },
  { k: 'frametime_ms', label: 'Frame time', color: 'var(--series-ft)', axis: 'ms', fmt: fmtMs, m: 'frametime', dash: '6 4' },
  { k: 'gpu_pct', label: 'GPU %', color: 'var(--series-gpu)', axis: 'pct', fmt: fmtPct, m: 'gpu_pct' },
  { k: 'cpu_pct', label: 'CPU %', color: 'var(--series-cpu)', axis: 'pct', fmt: fmtPct, m: 'cpu_pct' },
  { k: 'gpu_temp', label: 'GPU °C', color: 'var(--series-gtemp)', axis: 'temp', fmt: (v) => fmtC(v) ?? '—', m: 'gpu_temp' },
  { k: 'cpu_temp', label: 'CPU °C', color: 'var(--series-ctemp)', axis: 'temp', fmt: (v) => fmtC(v) ?? '—', m: 'cpu_temp' },
  { k: 'ram_mb', label: 'RAM', color: 'var(--series-ram)', axis: 'mb', fmt: fmtMB, m: 'game_ram' },
  { k: 'vram_mb', label: 'VRAM', color: 'var(--series-vram)', axis: 'mb', fmt: fmtMB, m: 'vram', agg: 'max' },
  { k: 'fps_min', label: 'FPS min', color: 'var(--series-fps)', axis: 'fps', fmt: fmtFps, m: 'live_fps', dash: '2 3', agg: 'min', pu: true },
  { k: 'frametime_max_ms', label: 'Frame time max', color: 'var(--series-ft)', axis: 'ms', fmt: fmtMs, m: 'frametime', dash: '2 3', agg: 'max', pu: true },
  { k: 'gpu_w', label: 'GPU W', color: 'var(--series-gpu)', axis: 'w', fmt: (v) => fmtW(v) ?? '—', m: 'gpu_power', dash: '1 3', pu: true },
  { k: 'cpu_w', label: 'CPU W', color: 'var(--series-cpu)', axis: 'w', fmt: (v) => fmtW(v) ?? '—', m: 'cpu_power', dash: '1 3', pu: true },
];
// Series hidden by default until switched on (keeps the chart readable).
const SERIES_DEFAULT_OFF = ['frametime_ms', 'gpu_temp', 'cpu_temp', 'fps_min', 'frametime_max_ms', 'gpu_w', 'cpu_w'];
// Which axis is drawn on the left and right: the first two that have a visible series.
const AXIS_ORDER = ['fps', 'pct', 'ms', 'temp', 'mb', 'w'];
const AXIS_TITLE = { fps: 'FPS', pct: '%', ms: 'ms', temp: '°C', mb: 'MB', w: 'W' };
let SERIES = SERIES_ALL;
const perfOff = () => prefs.get('perfOff3', SERIES_DEFAULT_OFF);
const perfMode = () => prefs.get('perfMode', 'raw');

// Telemetry by session id and mode, kept in memory. A finished session never
// changes; a live one is fetched again after a few seconds.
const perfCache = new Map();
const PERF_LIVE_TTL = 5000;
let perfSeq = 0;

async function loadPerf(id, mode = 'raw') {
  const key = `${id}|${mode}`;
  const c = perfCache.get(key);
  if (c && (!c.t.open || Date.now() - c.at < PERF_LIVE_TTL)) return c.t;
  const t = await api(`/api/sessions/${encodeURIComponent(id)}/telemetry${mode === 'unfiltered' ? '?mode=unfiltered' : ''}`);
  perfCache.set(key, { t, at: Date.now() });
  return t;
}
const perfCached = (id, mode) => perfCache.get(`${id}|${mode}`)?.t;
const perfForget = (id) => { for (const k of [...perfCache.keys()]) if (!id || k.startsWith(`${id}|`)) perfCache.delete(k); };

/** Open / close a session's performance graph. It opens at once (cached data,
 *  or a loading state); a response that arrives after the graph was closed,
 *  toggled again or navigated away from is ignored. */
async function togglePerf(row, id, btn) {
  if (!row) return;
  const next = row.nextElementSibling;
  if (next && next.classList.contains('sperf')) {
    next._seq = -1;
    next.remove();
    btn.classList.remove('on');
    row.classList.remove('open');
    btn.setAttribute('aria-expanded', 'false');
    return;
  }
  btn.classList.add('on');
  row.classList.add('open');
  btn.setAttribute('aria-expanded', 'true');
  const box = document.createElement('div');
  box.className = 'sperf';
  box.dataset.sid = id;
  row.after(box);
  openPerfIn(box, id);
}

/** Load (or take from the cache) and draw a session's telemetry into `box`,
 *  in the remembered Raw / Unfiltered mode. */
async function openPerfIn(box, id, mode = perfMode()) {
  const seq = ++perfSeq;
  box._seq = seq;
  box._id = id;
  const cached = perfCached(id, mode) || (mode !== 'raw' ? perfCached(id, 'raw') : null);
  if (cached) { box._t = cached; drawPerf(box); } else if (!box._t) box.innerHTML = '<div class="perf-loading"><span class="spin"></span>Loading telemetry…</div>';
  else box.classList.add('busy');
  try {
    let t = await loadPerf(id, mode);
    // Unfiltered asked for but the log is gone: fall back to the stored buckets.
    if (mode === 'unfiltered' && t.mode !== 'unfiltered') t = await loadPerf(id, 'raw');
    if (box._seq !== seq || !box.isConnected) return; // closed, reopened or navigated away
    box.classList.remove('busy');
    if (box._t !== t) { box._t = t; drawPerf(box); }
  } catch (err) {
    if (box._seq !== seq || !box.isConnected) return;
    box.classList.remove('busy');
    if (!box._t) box.innerHTML = `<div class="faint" style="padding:14px 16px">${esc(err.message)}</div>`;
  }
}

function niceMax(v) {
  if (!(v > 0)) return 1;
  const p = Math.pow(10, Math.floor(Math.log10(v)));
  for (const m of [1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10]) if (m * p >= v) return m * p;
  return 10 * p;
}

function drawPerf(box) {
  const t = box._t;
  const p = t.perf || {};
  const rows = t.timeline || [];
  SERIES = SERIES_ALL.filter((sr) => M(sr.m) && (!sr.pu || PU()));
  const off = perfOff();
  // A metric this session never recorded gets no card (Avg FPS always stays, with a plain note).
  const stat = (key, k, v, s) => (M(key) && (v !== '—' || key === 'avg_fps') ? `<div class="pst"><span class="k">${k}</span><span class="v">${v === '—' ? '<span class="faint" style="font-size:13px;font-weight:500">No FPS data yet</span>' : v}</span>${s && v !== '—' ? `<span class="s">${s}</span>` : ''}</div>` : '');
  const exact = p.mango_ingested ? 'exact, from the MangoHud log' : (p.fps_sample_count ? `${nf.format(p.fps_sample_count)} samples` : 'no FPS source');
  const pk = (avg, peak, f) => joinS(avg != null ? `avg ${f(avg)}` : null, peak != null ? `peak ${f(peak)}` : null);
  const stats = stat('avg_fps', 'Avg FPS', fmtFps(p.avg_fps), exact)
    + stat('median_fps', 'Mid', fmtFps(p.median_fps), 'median')
    + stat('high_fps', 'High', fmtFps(p.high_fps), 'p99')
    + stat('p1_low', '1% low', fmtFps(p.p1_low_fps), p.min_fps != null ? `min ${fmtFps(p.min_fps)}` : '')
    + stat('p01_low', '0.1% low', fmtFps(p.p01_low_fps), '')
    + stat('frametime', 'Frame time', fmtMs(p.frametime_avg_ms), p.frametime_p99_ms != null ? `p99 ${fmtMs(p.frametime_p99_ms)}` : '')
    + stat('cpu_pct', 'CPU', fmtPct(p.avg_cpu_pct), joinS(p.peak_cpu_pct != null ? `peak ${fmtPct(p.peak_cpu_pct)}` : null, M('cpu_mhz') ? fmtMHz(p.avg_cpu_mhz) : null))
    + (M('cpu_temp') || M('cpu_power') ? stat('cpu_pct', 'CPU temp · power', joinS(M('cpu_temp') ? fmtC(p.avg_cpu_temp) : null, M('cpu_power') ? fmtW(p.avg_cpu_w) : null) || '—', joinS(M('cpu_temp') && p.peak_cpu_temp != null ? `peak ${fmtC(p.peak_cpu_temp)}` : null, M('cpu_power') && p.peak_cpu_w != null ? `peak ${fmtW(p.peak_cpu_w)}` : null)) : '')
    + stat('gpu_pct', 'GPU', fmtPct(p.avg_gpu_pct), joinS(p.peak_gpu_pct != null ? `peak ${fmtPct(p.peak_gpu_pct)}` : null, M('gpu_mhz') ? fmtMHz(p.avg_gpu_mhz) : null))
    + (M('gpu_temp') || M('gpu_power') ? stat('gpu_pct', 'GPU temp · power', joinS(M('gpu_temp') ? fmtC(p.avg_gpu_temp) : null, M('gpu_power') ? fmtW(p.avg_gpu_w) : null) || '—', joinS(M('gpu_temp') && p.peak_gpu_temp != null ? `peak ${fmtC(p.peak_gpu_temp)}` : null, M('gpu_power') && p.peak_gpu_w != null ? `peak ${fmtW(p.peak_gpu_w)}` : null)) : '')
    + stat('game_ram', 'Game RAM', fmtMB(p.avg_ram_mb), p.peak_ram_mb != null ? `peak ${fmtMB(p.peak_ram_mb)}` : '')
    + stat('sys_ram', 'System RAM', fmtPct(p.avg_sys_ram_pct), p.peak_sys_ram_pct != null ? `peak ${fmtPct(p.peak_sys_ram_pct)}` : '')
    + stat('vram', 'VRAM peak', fmtMB(p.peak_vram_mb), p.vram_total_mb ? `of ${fmtMB(p.vram_total_mb)}` : pk(p.avg_vram_mb, null, fmtMB));
  const env = t.env && M('patch_badges') ? `<div class="perf-env">${envTags(t.env)}${t.env.gpu_name ? `<span class="faint">${esc(t.env.gpu_name)}</span>` : ''}</div>` : '';
  const has = (k) => rows.some((r) => r[k] != null);
  const pills = SERIES.map((sr) => `<button class="spill ${off.includes(sr.k) ? 'off' : ''}${sr.dash ? ' dashed' : ''}" data-series="${sr.k}" style="--sc:${sr.color}" ${has(sr.k) ? '' : 'disabled data-tip="Not recorded for this session"'}><i></i>${sr.label}</button>`).join('');
  const unf = t.mode === 'unfiltered';
  const canUnf = !!t.unfiltered_available || unf;
  const why = t.open ? 'Available once the session has ended and its MangoHud log is ingested' : 'Needs this session’s MangoHud log on disk (sessions sampled without MangoHud, or logs already cleaned up, have none)';
  const modes = `<div class="seg sm pmode" role="tablist" aria-label="Telemetry view">
      <button data-pmode="raw" class="${unf ? '' : 'on'}" data-tip="Stored buckets (~5 s; 30 s after two hours), loading stalls filtered from the stats">Raw</button>
      <button data-pmode="unfiltered" class="${unf ? 'on' : ''}" ${canUnf ? 'data-tip="Every MangoHud row, stalls and menu bursts included"' : `disabled data-tip="${esc(why)}"`}>Unfiltered</button></div>`;
  const bucket = rows.length ? rows[0].bucket_secs : 0;
  const hint = rows.length ? joinS(`${nf.format(rows.length)} points`, bucket ? `${bucket}s buckets` : null,
    PU() && unf && t.unfiltered_source ? `${nf.format(t.unfiltered_source.rows)} log rows from ${t.unfiltered_source.files} file${t.unfiltered_source.files === 1 ? '' : 's'}` : null) : '';
  const chart = M('session_chart') ? `<div class="perf-chart-head"><div class="legend">${pills}</div><div class="pch-r"><span class="hint">${hint}</span>${modes}</div></div>
    ${rows.length ? perfChart(t, off) : `<div class="empty"><b>No telemetry for this session</b>${t.open ? 'Samples appear here within a few seconds.' : 'Sessions rebuilt from logs and older sessions have none.'}</div>`}` : '';
  const srv = (t.servers || []).length ? `<div class="perf-srv"><span class="lbl">Servers</span>${t.servers.map((x) => `<span class="srv-chip">${esc(x.label)} <span class="faint">${esc(dur(x.duration_secs))}${M('avg_fps') && x.avg_fps != null ? ` · ${fmtFps(x.avg_fps)} FPS` : ''}</span></span>`).join('')}</div>` : '';
  // The graph leads, then environment, servers and stats.
  const grid = `<div class="perf-stats" style="${balCols((stats.match(/class="pst"/g) || []).length, 110, 0)}">${stats}</div>`;
  box.innerHTML = `${chart}${env}${srv}${grid}`;
  if (!box._bound) {
    // Bound once per box: redraws replace the contents, not the box.
    box._bound = true;
    box.addEventListener('click', (e) => {
      const b = e.target.closest('[data-series]');
      if (b && !b.disabled) {
        const o = perfOff();
        prefs.set('perfOff3', o.includes(b.dataset.series) ? o.filter((x) => x !== b.dataset.series) : [...o, b.dataset.series]);
        drawPerf(box);
        return;
      }
      const m = e.target.closest('[data-pmode]');
      if (m && !m.disabled && !m.classList.contains('on')) {
        prefs.set('perfMode', m.dataset.pmode);
        $$('[data-pmode]', box).forEach((x) => x.classList.toggle('on', x === m));
        openPerfIn(box, box._id || box.dataset.sid, m.dataset.pmode);
      }
    });
  }
  bindPerfHover(box);
}

/** Combine neighbouring buckets so a long session draws at most ~`max` points. */
function downsample(rows, max) {
  if (!max || rows.length <= max) return rows;
  const g = Math.ceil(rows.length / max);
  const out = [];
  for (let i = 0; i < rows.length; i += g) {
    const part = rows.slice(i, i + g);
    const last = part[part.length - 1];
    const r = { offset_sec: part[0].offset_sec, bucket_secs: last.offset_sec + last.bucket_secs - part[0].offset_sec };
    for (const sr of SERIES) {
      const vs = part.map((x) => x[sr.k]).filter((v) => v != null);
      if (!vs.length) { r[sr.k] = null; continue; }
      r[sr.k] = sr.agg === 'max' ? vs.reduce((a, b) => (b > a ? b : a)) : sr.agg === 'min' ? vs.reduce((a, b) => (b < a ? b : a)) : vs.reduce((a, b) => a + b, 0) / vs.length;
    }
    out.push(r);
  }
  return out;
}

const maxOfRows = (rows, k) => rows.reduce((m, r) => (r[k] != null && r[k] > m ? r[k] : m), 0);

/** Scales per axis. Nothing is clipped: every scale reaches the series' own peak. */
function perfScales(rows, on, t, off) {
  const mx = (k) => (on.some((s) => s.k === k) ? maxOfRows(rows, k) : 0);
  const pctOn = on.some((s) => s.axis === 'pct');
  const tmax = Math.max(mx('gpu_temp'), mx('cpu_temp'));
  return {
    fps: niceMax(Math.max(mx('fps'), mx('fps_min')) * 1.06),
    ms: niceMax(Math.max(mx('frametime_ms'), mx('frametime_max_ms')) * 1.08),
    pct: 100,
    // Temperatures share the % axis while they fit under 100 (°C and % read the same there).
    temp: pctOn && tmax <= 100 ? 100 : Math.max(100, niceMax(tmax * 1.05)),
    mb: niceMax(Math.max(mx('ram_mb'), mx('vram_mb'), t.perf?.vram_total_mb && on.some((s) => s.k === 'vram_mb') ? t.perf.vram_total_mb : 0)),
    w: niceMax(Math.max(mx('gpu_w'), mx('cpu_w')) * 1.08),
  };
}

function perfChart(t, off) {
  const rows = downsample(t.timeline, Number(UI('graph_points', 2000)) || 0);
  const span = rows.reduce((m, r) => Math.max(m, r.offset_sec + r.bucket_secs), 0);
  const dur = Math.max(1, t.duration_secs || 0, span);
  const on = SERIES.filter((sr) => !off.includes(sr.k) && rows.some((r) => r[sr.k] != null));
  const scale = perfScales(rows, on, t, off);
  const W = 1000, H = 240;
  // Positions always span the whole session (0 … dur), whatever the number of
  // buckets, and are clamped into the drawing area.
  const X = (sec) => Math.min(W, Math.max(0, (sec / dur) * W));
  const Y = (v, axis) => H - (Math.min(Math.max(v, 0), scale[axis]) / scale[axis]) * H;
  // Few buckets (a short session, or one with long gaps): draw each bucket as a
  // flat step over the time it covers, so a single point is still a visible line
  // and nothing is squeezed against the left edge.
  const steps = rows.length < 60;
  const lines = on.map((sr) => {
    let d = '', prev = null;
    for (const r of rows) {
      const v = r[sr.k];
      if (v == null || !Number.isFinite(v)) { prev = null; continue; }
      const gap = prev && r.offset_sec - (prev.offset_sec + prev.bucket_secs) > Math.max(prev.bucket_secs, r.bucket_secs) * 2;
      const y = Y(v, sr.axis).toFixed(1);
      const cmd = !prev || gap ? 'M' : 'L';
      if (steps) d += `${cmd}${X(r.offset_sec).toFixed(1)},${y}L${X(r.offset_sec + r.bucket_secs).toFixed(1)},${y}`;
      else d += `${cmd}${X(r.offset_sec + r.bucket_secs / 2).toFixed(1)},${y}`;
      prev = r;
    }
    const glow = sr.k === 'fps' ? `<path d="${d}" fill="none" stroke="${sr.color}" stroke-opacity=".16" stroke-width="7" vector-effect="non-scaling-stroke" stroke-linejoin="round"/>` : '';
    return `${glow}<path d="${d}" fill="none" stroke="${sr.color}" stroke-width="${sr.k === 'fps' ? 2 : 1.5}" ${sr.dash ? `stroke-dasharray="${sr.dash}"` : ''} vector-effect="non-scaling-stroke" stroke-linejoin="round" stroke-linecap="round"/>`;
  }).join('');
  const axes = AXIS_ORDER.filter((a) => on.some((sr) => sr.axis === a || (a === 'pct' && sr.axis === 'temp' && scale.temp === 100)));
  const leftAxis = axes[0] || 'pct';
  const rightAxis = axes.find((a) => a !== leftAxis && !(a === 'temp' && leftAxis === 'pct' && scale.temp === 100)) || null;
  const lab = (axis, v) => (axis === 'fps' ? fmtFps(v) : axis === 'pct' ? `${Math.round(v)}%` : axis === 'ms' ? `${Math.round(v)} ms` : axis === 'temp' ? `${Math.round(v)}°` : axis === 'w' ? `${Math.round(v)} W` : fmtMB(v));
  const ticks = [0, 0.25, 0.5, 0.75, 1];
  const grid = ticks.map((f) => `<div class="gl" style="bottom:${f * 100}%"><span class="l">${lab(leftAxis, scale[leftAxis] * f)}</span>${rightAxis ? `<span class="r">${lab(rightAxis, scale[rightAxis] * f)}</span>` : ''}</div>`).join('');
  const rightTitle = rightAxis === 'pct' && on.some((s) => s.axis === 'temp') && scale.temp === 100 ? '% · °C' : AXIS_TITLE[rightAxis];
  const titles = `<span class="pt l">${AXIS_TITLE[leftAxis]}</span>${rightAxis ? `<span class="pt r">${rightTitle}</span>` : ''}`;
  // x axis: local clock time (the session's timezone), evenly spaced, with vertical grid lines.
  const tf = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', ...(dur < 600 ? { second: '2-digit' } : {}), hourCycle: 'h23', timeZone: t.timezone || undefined });
  const n = dur < 30 ? 2 : 6;
  const xs = Array.from({ length: n + 1 }, (_, i) => i / n);
  const vgrid = xs.slice(1, -1).map((f) => `<i style="left:${f * 100}%"></i>`).join('');
  const xt = xs.map((f) => `<span style="left:${f * 100}%">${tf.format(new Date((t.start + dur * f) * 1000))}</span>`).join('');
  return `<div class="pchart" data-dur="${dur}" data-scale='${JSON.stringify(scale)}'>
    ${titles}<div class="pgrid">${grid}</div><div class="vgrid">${vgrid}</div>
    <svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none" aria-hidden="true">${lines}</svg>
    <div class="xhair" hidden></div><div class="pdots"></div>
    <div class="paxis">${xt}</div></div>`;
}

function elapsed(s) {
  s = Math.round(s);
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = s % 60;
  return h ? `${h}:${pad2(m)}:${pad2(sec)}` : `${m}:${pad2(sec)}`;
}

function bindPerfHover(box) {
  const c = box.querySelector('.pchart');
  if (!c) return;
  const t = box._t;
  const rows = downsample(t.timeline, Number(UI('graph_points', 2000)) || 0);
  const dur = Number(c.dataset.dur);
  const scale = JSON.parse(c.dataset.scale);
  const off = perfOff();
  const on = SERIES.filter((sr) => !off.includes(sr.k) && rows.some((r) => r[sr.k] != null));
  const xh = c.querySelector('.xhair'), dots = c.querySelector('.pdots');
  const tf = new Intl.DateTimeFormat('en-GB', { hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23', timeZone: t.timezone || undefined });
  const svg = c.querySelector('svg');
  const leave = () => { xh.hidden = true; dots.innerHTML = ''; tip.hidden = true; };
  svg.addEventListener('mouseleave', leave);
  svg.addEventListener('mousemove', (e) => {
    if (!rows.length) return;
    const b = svg.getBoundingClientRect();
    const sec = ((e.clientX - b.left) / b.width) * dur;
    // Rows are in time order: binary search for the nearest bucket.
    let lo = 0, hi = rows.length - 1;
    while (lo < hi) { const mid = (lo + hi) >> 1; if (rows[mid].offset_sec + rows[mid].bucket_secs / 2 < sec) lo = mid + 1; else hi = mid; }
    const mid = (r) => r.offset_sec + r.bucket_secs / 2;
    const best = lo > 0 && Math.abs(mid(rows[lo - 1]) - sec) < Math.abs(mid(rows[lo]) - sec) ? rows[lo - 1] : rows[lo];
    const fx = Math.min(1, Math.max(0, mid(best) / dur));
    xh.hidden = false;
    xh.style.left = `${fx * 100}%`;
    dots.innerHTML = on.filter((sr) => best[sr.k] != null).map((sr) => `<i style="left:${fx * 100}%;bottom:${(Math.min(Math.max(best[sr.k], 0), scale[sr.axis]) / scale[sr.axis]) * 100}%;background:${sr.color}"></i>`).join('');
    const when = tf.format(new Date((t.start + best.offset_sec) * 1000));
    tip.innerHTML = `<b>${when}</b> <span class="faint">· ${elapsed(best.offset_sec)} in · ${Math.round(best.bucket_secs)}s ${t.mode === 'unfiltered' ? 'unfiltered' : 'avg'}</span>` + on.map((sr) => `<div class="row"><i style="background:${sr.color}"></i>${sr.label}<span style="margin-left:auto;padding-left:14px">${sr.fmt(best[sr.k])}</span></div>`).join('');
    tip.hidden = false;
    const w = tip.offsetWidth, h = tip.offsetHeight;
    let x = e.clientX + 16, y = e.clientY - h - 12;
    if (x + w > innerWidth - 8) x = e.clientX - w - 16;
    if (y < 8) y = e.clientY + 16;
    tip.style.left = x + 'px';
    tip.style.top = y + 'px';
  });
}

// ---------- artwork panel & tags (game page, Manage) ----------
const ART_KINDS = [['banner', 'Banner', 'wide hero, ideally 1920×620 or larger'], ['icon', 'Icon', 'square'], ['cover', 'Cover', 'portrait 2:3'], ['logo', 'Logo', 'transparent PNG']];
const ART_LABEL = { icon: 'Icon', cover: 'Cover', banner: 'Banner', logo: 'Logo' };
/** Below these widths an image counts as low-res (same thresholds as the server). */
const ART_MIN_W = { icon: 256, cover: 600, banner: 1600, logo: 400 };
const resText = (r) => (Array.isArray(r) && r[0] ? `${r[0]}×${r[1]}` : null);
const ART_SRC = { custom: 'Custom', 'steam-local': 'Steam (local)', lutris: 'Lutris', heroic: 'Heroic', flatpak: 'Flatpak', 'steam-cdn': 'Steam store', roblox: 'Roblox', steamgriddb: 'SteamGridDB', restored: 'Restored', none: 'None' };
const artCache = new Map();
/** Only pb-track's own images are ever shown: anything not served from this origin is dropped. */
const localUrl = (u) => (typeof u === 'string' && u.startsWith('/') && !u.startsWith('//') ? u : null);

function artSlotHTML(g, kind, label, ratio, s) {
  const url = localUrl(s ? s.url : g[kind]);
  const st = s?.status;
  const real = s ? s.real !== false : !isMonoUrl(url);
  const res = real && s?.width ? `${s.width}×${s.height}` : null;
  const low = real && (s?.low_res ?? (s?.width ? s.width < ART_MIN_W[kind] : false));
  const src = s?.source && s.source !== 'none' ? `<span class="tag">${esc(ART_SRC[s.source] || s.source)}</span>` : '';
  const badge = s ? `${src}${res ? `<span class="ares${low ? ' low' : ''}">${res}</span>` : ''}${low ? `<span class="badge warn" data-tip="${tipEsc(`Under ${ART_MIN_W[kind]} px wide. Re-pull HQ looks for a sharper one.`)}">low-res</span>` : ''}${st && st !== 'ok' ? `<span class="badge warn">${esc(st)}</span>` : ''}${s.custom && s.source !== 'custom' ? '<span class="badge">custom</span>' : ''}` : '';
  const id = esc(g.id);
  const alt = kind === 'logo' ? `Logo of ${g.name}` : `${label} of ${g.name}`;
  const prev = url && (real || kind !== 'logo') ? img(url, '', alt, mono(g.name, kind === 'banner')) : '<span class="faint">No image</span>';
  return `<div class="aslot k-${kind}"><div class="aprev">${prev}</div>
    <div class="ameta"><div class="arow"><b>${label}</b><span class="faint">${ratio}</span></div>${badge ? `<div class="arow">${badge}</div>` : ''}
      ${s?.error ? `<div class="aerr">${esc(s.error)}</div>` : ''}${s?.fetched_label ? `<div class="faint">checked ${esc(s.fetched_label)}</div>` : ''}${s && s.real === false && !s.error && kind !== 'logo' ? '<div class="faint">monogram placeholder</div>' : ''}
      <div class="abtns" data-w>
        <button type="button" class="btn sm" data-upload="${id}" data-kind="${kind}">Upload</button>
        <button type="button" class="btn sm" data-arturl="${id}" data-kind="${kind}">Use URL</button>
        ${s && !s.custom ? `<button type="button" class="btn sm" data-arthq="${id}" data-kind="${kind}" data-tip="Look for a high-resolution ${ART_LABEL[kind].toLowerCase()} (SteamGridDB when a key is set). The current one is kept as a backup.">Re-pull HQ</button>` : ''}
        ${s?.can_restore ? `<button type="button" class="btn sm ghost" data-artrestore="${id}" data-kind="${kind}" data-tip="Put back the image this one replaced">Restore previous</button>` : ''}
        ${s?.custom ? `<button type="button" class="btn sm ghost" data-artreset="${id}" data-kind="${kind}">Reset to auto</button>` : ''}
      </div></div></div>`;
}

function artPanelHTML(g, a) {
  const slots = a?.slots || {};
  // An older server has no logo slot: leave it out rather than offer a dead upload.
  const kinds = ART_KINDS.filter(([k]) => k !== 'logo' || slots.logo || (a === undefined && 'logo' in g));
  const hint = a ? 'Cached locally, served by pb-track only' : (a === null ? 'Artwork details need a newer pb-track server' : 'Loading…');
  return `<div class="section-head"><h2>Artwork</h2><div class="sh-r"><span class="hint">${hint}</span>
      <button type="button" class="btn sm ghost" data-w data-artpull="${esc(g.id)}" data-tip="Look for missing images again, now">${icon('refresh')}Re-pull</button>
      ${a ? `<button type="button" class="btn sm" data-w data-arthq="${esc(g.id)}" data-tip="Replace low-res or store art with high-resolution versions. Custom uploads are kept; replaced images can be restored.">Re-pull HQ art</button>` : ''}</div></div>
    <div class="card art-panel gart">${kinds.map(([k, l, r]) => artSlotHTML(g, k, l, r, slots[k])).join('')}</div>`;
}

async function loadArtPanel(g) {
  const a = await apiSoft(`/api/artwork/${encodeURIComponent(g.id)}`);
  artCache.set(g.id, a);
  const el = $('#art-sec');
  if (el && gameData?.id === g.id) el.innerHTML = artPanelHTML(g, a);
}

/** After "Re-pull HQ": the server only swaps in a strictly larger image, so the slot may stay
 *  as it is. Look again after ~4 s and ~10 s; redraw on a change, else say so once. */
function hqRecheck(id, kind) {
  const sig = (a) => JSON.stringify(Object.entries(a?.slots || {}).filter(([k]) => !kind || k === kind).map(([k, s]) => [k, s?.url, s?.width, s?.height, s?.source]));
  let before = sig(artCache.get(id));
  let changed = false;
  [4000, 10000].forEach((ms, i) => setTimeout(async () => {
    if (gameData?.id !== id || !$('#art-sec')) return;
    await loadArtPanel(gameData);
    const now = sig(artCache.get(id));
    if (now !== before) {
      before = now;
      if (!$('.modal-wrap')) { swrCache.clear(); render({ soft: true }); }
      if (!changed) toast(`Sharper ${kind ? ART_LABEL[kind].toLowerCase() : 'artwork'} found`);
      changed = true;
      return;
    }
    if (i === 1 && !changed) toast(`Already the best available ${kind ? ART_LABEL[kind].toLowerCase() : 'artwork'}`);
  }, ms));
}

/** After a background re-pull, look again a couple of times. */
function artRecheck(id) {
  let before = JSON.stringify(artCache.get(id)?.slots || null);
  [3500, 9000, 20000].forEach((ms) => setTimeout(async () => {
    if (gameData?.id !== id || !$('#art-sec')) return;
    await loadArtPanel(gameData);
    // New images arrived: redraw the page so the hero shows them too.
    const now = JSON.stringify(artCache.get(id)?.slots || null);
    if (now !== before && !$('.modal-wrap') && gameData?.id === id) { before = now; swrCache.clear(); render({ soft: true }); }
  }, ms));
}

document.addEventListener('click', async (e) => {
  const u = e.target.closest('[data-arturl]');
  const r = e.target.closest('[data-artreset]');
  const p = e.target.closest('[data-artpull]');
  const hq = e.target.closest('[data-arthq]');
  const rs = e.target.closest('[data-artrestore]');
  const b = u || r || p || hq || rs;
  if (!b || b.disabled) return;
  const id = b.dataset.arturl || b.dataset.artreset || b.dataset.artpull || b.dataset.arthq || b.dataset.artrestore;
  const kind = b.dataset.kind || null;
  if (hq || rs) {
    b.disabled = true;
    try {
      if (hq) {
        const res = await post('/api/artwork/refresh', { ids: [id], force: true, hq: true, kinds: kind ? [kind] : null });
        toast(res.started === false ? 'A refresh is already running' : (res.note || `Looking for a high-resolution ${kind ? ART_LABEL[kind].toLowerCase() : 'set of artwork'} in the background…`), false, res.note ? 6000 : 3200);
        if (res.started !== false) hqRecheck(id, kind);
      } else {
        await post('/api/artwork/restore', { id, kind });
        toast(`Previous ${ART_LABEL[kind].toLowerCase()} restored`);
        artCache.delete(id);
        afterMutation();
      }
    } catch (err) { toast(err.status === 404 ? (rs ? 'No previous image to restore' : 'This needs a newer pb-track server.') : err.message, true); }
    b.disabled = false;
    return;
  }
  if (u) {
    // The server downloads it: the browser never loads the address itself.
    const url = await modal({
      title: `Use an image URL for the ${ART_LABEL[kind].toLowerCase()}`, ok: 'Download',
      body: `<label class="mlabel">Image address (http or https)<input class="field" type="url" id="art-url" placeholder="https://example.org/cover.png" autocomplete="off"></label>
        <p class="faint">pb-track downloads it on the server (up to 15 MB, must be an image) and keeps a local copy. It is not previewed here.</p>`,
      validate: (box) => { const ok = /^https?:\/\/\S+$/i.test($('#art-url', box).value.trim()); if (!ok) $('#art-url', box).setAttribute('aria-invalid', 'true'); return ok; },
      collect: (box) => $('#art-url', box).value.trim(),
    });
    if (!url) return;
    b.disabled = true;
    try { await post('/api/artwork/url', { id, kind, url }); toast(`${ART_LABEL[kind]} downloaded`); artCache.delete(id); afterMutation(); } catch (err) { toast(err.message, true); b.disabled = false; }
    return;
  }
  b.disabled = true;
  try {
    if (r) { await post('/api/artwork/reset', { id, kind }); toast(`${ART_LABEL[kind] || 'Artwork'} reset to automatic`); artCache.delete(id); afterMutation(); }
    else { const res = await post('/api/artwork/refresh', { ids: [id], force: true }); toast(res.started === false ? 'A refresh is already running' : 'Re-pulling artwork in the background…'); artRecheck(id); b.disabled = false; }
  } catch (err) { toast(err.message, true); b.disabled = false; }
});

/** Tags of one game as chips; × removes, “+ Tag” adds (user tags). */
function tagChips(id, tags) {
  const t = tags || [];
  return `<span class="tchips">${t.map((x) => `<span class="tchip">${esc(x)}<button type="button" class="tx" data-w data-untag="${esc(id)}" data-tag="${esc(x)}" aria-label="Remove tag ${esc(x)}">×</button></span>`).join('')}<button type="button" class="tchip add" data-w data-addtag="${esc(id)}">+ Tag</button></span>`;
}

let tagList = null;
async function knownTags() {
  if (!tagList) tagList = ((await apiSoft('/api/tags')) || {}).tags || [];
  return tagList;
}

async function askTag(title, ok = 'Add', suggest) {
  const tags = suggest || (await knownTags()).map((t) => t.tag);
  return modal({
    title, ok,
    body: `<label class="mlabel">Tag<input class="field" id="tag-in" list="tag-dl" maxlength="40" placeholder="e.g. Roguelike" autocomplete="off"></label><datalist id="tag-dl">${tags.map((t) => `<option value="${esc(t)}">`).join('')}</datalist>`,
    validate: (box) => !!$('#tag-in', box).value.trim(),
    collect: (box) => $('#tag-in', box).value.trim(),
  });
}

document.addEventListener('click', async (e) => {
  const a = e.target.closest('[data-addtag]');
  const x = e.target.closest('[data-untag]');
  if (!a && !x) return;
  e.preventDefault();
  e.stopPropagation();
  const id = (a || x).dataset.addtag || x.dataset.untag;
  const tag = a ? await askTag('Add a tag') : x.dataset.tag;
  if (!tag) return;
  try {
    await post('/api/games/tags', { ids: [id], add: a ? [tag] : [], remove: a ? [] : [tag] });
    tagList = null;
    toast(a ? `Tagged “${tag}”` : `Removed “${tag}”`);
    afterMutation();
  } catch (err) { toast(err.message, true); }
});

// ---------- manage ----------
let mgData = null;
const mgSel = new Set();
let mgLast = null;
let mgVerify = null; // last DB verify result
let impFile = null; // bundle picked for import
let impResult = null; // dry run / apply result
const MG_FILTERS = [['all', 'All'], ['zero', 'Zero-hour'], ['short', 'Under 5 min'], ['helper', 'Helpers'], ['no_art', 'No artwork'], ['art_low', 'Low-res art'], ['unident', 'Unidentified'], ['hidden', 'Hidden'], ['ignored', 'Ignored'], ['merged', 'Merged']];
const BULK_LABEL = { ignore: 'Ignore', unignore: 'Unignore', hide: 'Hide', unhide: 'Unhide', merge: 'Merge', art: 'Re-pull artwork', hq: 'Re-pull HQ art', identify: 'Identify', tag: 'Add tag', untag: 'Remove tag' };

/** Flags from the server, or worked out here for an older one. */
const mgFlags = (a) => a.flags || { zero: !a.total_secs, short: a.total_secs > 0 && a.total_secs < 300, helper: false, no_art: a.has_art === false };
/** Not identified and worth identifying: ignored games and helpers don't count (Manage chip and Settings agree). */
const unidentified = (a) => a.identified === false && !a.ignored && !mgFlags(a).helper;
function mgMatch(a, f) {
  const fl = mgFlags(a);
  switch (f) {
    case 'zero': return !!fl.zero;
    case 'short': return !!fl.short && !fl.zero; // the server's `short` includes zero-time games
    case 'helper': return !!fl.helper;
    case 'no_art': return !!fl.no_art;
    case 'art_low': return !!a.art_low;
    case 'unident': return unidentified(a);
    case 'hidden': return !!a.hidden;
    case 'ignored': return !!a.ignored;
    case 'merged': return (a.merged_from || []).length > 0;
    default: return true;
  }
}

/** Filters that need a field an older server does not send are left out. */
const MG_NEEDS = { art_low: 'art_low', unident: 'identified' };
const mgFilterOk = (k) => !MG_NEEDS[k] || mgData.rows.some((a) => MG_NEEDS[k] in a);

function mgVisible() {
  const q = prefs.get('mgQ', '').trim().toLowerCase();
  const f0 = prefs.get('mgF', 'all');
  const f = mgFilterOk(f0) ? f0 : 'all';
  const kind = prefs.get('mgKind', '');
  const st = prefs.get('mgSort', { k: 'total_secs', d: -1 });
  const rows = mgData.rows.filter((a) => (!kind || a.kind === kind) && mgMatch(a, f)
    && (!q || [a.name, a.raw_name, a.id, a.exe_path, ...(a.tags || [])].some((x) => String(x || '').toLowerCase().includes(q))));
  const key = { name: (a) => a.name.toLowerCase(), launcher: (a) => a.launcher || '', total_secs: (a) => a.total_secs || 0, sessions: (a) => a.sessions || 0, last: (a) => a.last_played || 0 }[st.k] || ((a) => a.total_secs || 0);
  return rows.sort((a, b) => { const x = key(a), y = key(b); return (typeof x === 'string' ? x.localeCompare(y) : x - y) * st.d || (b.total_secs || 0) - (a.total_secs || 0); });
}

function mgChips() {
  const f0 = prefs.get('mgF', 'all');
  const f = mgFilterOk(f0) ? f0 : 'all';
  const kind = prefs.get('mgKind', '');
  const base = mgData.rows.filter((a) => !kind || a.kind === kind);
  return MG_FILTERS.filter(([k]) => mgFilterOk(k)).map(([k, l]) => `<button type="button" class="fchip ${k === f ? 'on' : ''}" data-mgf="${k}" aria-pressed="${k === f}">${l}<span class="n">${nf.format(base.filter((a) => mgMatch(a, k)).length)}</span></button>`).join('');
}

function mgStatus(a) {
  const fl = mgFlags(a);
  // Warnings stay chips; neutral facts read as one muted line ("hidden · <5m · no art").
  const b = [], facts = [];
  if (a.ignored) b.push('<span class="badge warn">ignored</span>');
  if (fl.helper) b.push('<span class="badge warn" data-tip="Looks like a launcher, helper, crash handler or updater">helper</span>');
  if (a.hidden) facts.push('hidden');
  if ((a.merged_from || []).length) facts.push(`<span data-tip="${tipEsc(`Merged: ${a.merged_from.join(', ')}`)}">merged ${a.merged_from.length}</span>`);
  if (fl.zero) facts.push('0h');
  else if (fl.short) facts.push('&lt;5m');
  if (fl.no_art) facts.push('no art');
  else if (a.art_low) facts.push(`<span data-tip="${tipEsc(artResLine(a.art_res))}">low-res art</span>`);
  if (facts.length) b.push(`<span class="faint">${facts.join(' · ')}</span>`);
  return b.join(' ');
}

/** "Icon 64×64 (low) · Cover — · Banner 1920×620" for a Manage row. */
function artResLine(r) {
  if (!r) return 'Resolution unknown';
  return ['banner', 'cover', 'icon', 'logo'].filter((k) => k in r).map((k) => {
    const t = resText(r[k]);
    return `${ART_LABEL[k]} ${t ? `${t}${r[k][0] < ART_MIN_W[k] ? ' (low)' : ''}` : '—'}`;
  }).join(' · ');
}

function mgTable() {
  const rows = mgVisible();
  if (!rows.length) return `<div class="empty"><b>${mgData.rows.length ? 'Nothing matches' : 'Nothing discovered yet'}</b>${mgData.rows.length ? 'Try another filter or search.' : 'Games appear here once you play them.'}</div>`;
  const st = prefs.get('mgSort', { k: 'total_secs', d: -1 });
  const allOn = rows.every((r) => mgSel.has(r.id));
  const th = (k, l, r = false) => `<th class="sortable ${r ? 'r' : ''}" data-mgsort="${k}" tabindex="0" aria-sort="${st.k === k ? (st.d < 0 ? 'descending' : 'ascending') : 'none'}">${l}${st.k === k ? `<span class="arr">${st.d < 0 ? '↓' : '↑'}</span>` : ''}</th>`;
  const ro = RO();
  return `<div class="tbl-wrap"><table class="tbl xtbl mgtbl"><thead><tr>
      <th class="ck" data-w><input type="checkbox" id="mg-all" ${allOn ? 'checked' : ''} aria-label="Select all ${rows.length} visible"></th>
      ${th('name', 'Name')}${th('launcher', 'Source')}<th>Tags</th>${th('total_secs', 'Total', true)}${th('sessions', 'Sessions', true)}${th('last', 'Last played')}<th>Status</th><th></th></tr></thead><tbody>
    ${rows.map((a) => {
      const on = mgSel.has(a.id);
      const sub = a.kind === 'roblox' ? (a.place_ids || []).map((p) => `place ${p}`).join(' · ') : (a.exe_path || a.raw_name || a.id);
      return `<tr class="mg-row ${a.ignored || a.hidden ? 'ignored' : ''} ${on ? 'picked' : ''}" data-id="${esc(a.id)}">
        <td class="ck" data-w><input type="checkbox" data-mgsel="${esc(a.id)}" ${on ? 'checked' : ''} aria-label="Select ${esc(a.name)}"></td>
        <td><div class="gname">${img(a.icon, 'icon-img', '', mono(a.name))}<div class="mg-nm">${ro ? `<div class="mg-name">${esc(a.name)}</div>` : `<input class="field" data-alias="${esc(a.id)}" value="${esc(a.name)}" data-orig="${esc(a.name)}" placeholder="${esc(a.raw_name || '')}" aria-label="Display name of ${esc(a.name)}">`}
          <div class="mg-path" title="${esc(sub)}"><bdi>${esc(sub)}</bdi></div></div></div></td>
        <td>${pill(a.launcher, a.runner)}</td>
        <td class="mg-tags">${tagChips(a.id, a.tags)}</td>
        <td class="r"><b>${hrs(a.total_secs)}</b></td><td class="r">${nf.format(a.sessions || 0)}</td>
        <td class="muted">${esc(a.last_played_label || '—')}</td>
        <td class="mg-st">${mgStatus(a)}</td>
        <td class="r"><a class="btn sm ghost" href="${gameHref(a.id)}" aria-label="Open ${esc(a.name)}">${icon('chev-r')}</a></td></tr>`;
    }).join('')}</tbody></table></div>`;
}

function mgBarHTML() {
  if (!mgSel.size || RO()) return '';
  const sel = mgData.rows.filter((r) => mgSel.has(r.id));
  const kinds = new Set(sel.map((r) => r.kind));
  const secs = sel.reduce((a, r) => a + (r.total_secs || 0), 0);
  const mergeWhy = sel.length < 1 ? '' : kinds.size > 1 ? 'Pick only executables or only Roblox experiences' : '';
  const b = (a, ic, why = '') => `<span ${why ? `data-tip="${esc(why)}"` : ''}><button type="button" class="btn sm" data-bulk="${a}" ${why ? 'disabled' : ''}>${icon(ic)}${a === 'merge' ? 'Merge into…' : BULK_LABEL[a]}</button></span>`;
  return `<div class="bb-in" role="toolbar" aria-label="Selected games"><b>${plural(sel.length, 'game')} selected</b><span class="faint">${hrs(secs)}</span><span class="grow"></span>
    ${b('ignore', 'eye-off')}${b('unignore', 'refresh')}${b('hide', 'eye-off')}${b('unhide', 'grid')}${b('merge', 'merge', mergeWhy)}${b('art', 'image')}${b('hq', 'image')}${mgFilterOk('unident') ? b('identify', 'search') : ''}${b('tag', 'tag')}${b('untag', 'tag')}
    <button type="button" class="btn sm ghost" data-bulk-clear>Clear</button></div>`;
}

/** Selection changed: tick boxes, row highlight, header box and bar, without a redraw. */
function mgSync() {
  $$('[data-mgsel]').forEach((c) => { c.checked = mgSel.has(c.dataset.mgsel); c.closest('tr').classList.toggle('picked', c.checked); });
  const all = $('#mg-all');
  if (all) {
    const vis = $$('[data-mgsel]');
    const n = vis.filter((c) => c.checked).length;
    all.checked = vis.length > 0 && n === vis.length;
    all.indeterminate = n > 0 && n < vis.length;
  }
  const bar = $('#mg-bar');
  if (bar) { bar.innerHTML = mgBarHTML(); bar.classList.toggle('on', !!bar.innerHTML); }
}

/** Ask before a high-resolution re-pull: how many games, and where the art would come from. */
async function confirmHQ(ids, lowCount) {
  const st = await apiSoft('/api/artwork/status');
  const key = st?.sgdb;
  const src = key === true ? '<p>A SteamGridDB key is set: pb-track looks for the sharpest SteamGridDB banner, cover, logo and icon of each game.</p>'
    : key === false ? '<p>No SteamGridDB key is set, so pb-track uses the best Steam store art where there is some. Set <code>steamgriddb_api_key</code> under <code>[artwork]</code> in config.toml for more.</p>'
    : '<p class="faint">Could not check whether a SteamGridDB key is set.</p>';
  const off = st?.remote === false ? '<div class="warnbox">Downloads are off (Settings → Artwork), so nothing will be downloaded.</div>' : '';
  return modal({
    title: `Re-pull HQ art for ${plural(ids.length, 'game')}`, ok: 'Re-pull HQ',
    body: `${off}${src}${lowCount != null && ids.length > 1 ? `<p class="faint">${lowCount === ids.length ? 'All of them have' : `${nf.format(lowCount)} of them ${lowCount === 1 ? 'has' : 'have'}`} low-res art.</p>` : ''}
      <p class="faint">Missing, low-res and store images are replaced; custom uploads are kept. Each replaced image is backed up and can be restored on the game page.</p>`,
  });
}

async function runHQ(ids) {
  try {
    const r = await post('/api/artwork/refresh', { ids, force: true, hq: true, kinds: null });
    toast(r.started === false ? 'A refresh is already running' : (r.note || `Looking for high-resolution art for ${plural(ids.length, 'game')} in the background…`), false, r.note ? 6000 : 3200);
    return true;
  } catch (e) { toast(e.status === 404 ? 'This needs a newer pb-track server.' : e.message, true); return false; }
}

/** Look games up on the Steam store in the background; `ids` null means every unidentified game. */
async function runIdentify(ids) {
  try {
    const r = await post('/api/identify', { ids, force: ids != null });
    toast(r.started === false ? 'Identification is already running'
      : r.note || (ids ? `Identifying ${plural(ids.length, 'game')} in the background…` : 'Identifying games in the background…'), false, r.note ? 6000 : 3200);
    return true;
  } catch (e) { toast(e.status === 404 ? 'Identifying games needs a newer pb-track server.' : e.message, true); return false; }
}

async function mgBulk(action) {
  const ids = [...mgSel];
  if (!ids.length) return;
  if (action === 'identify') {
    if (await runIdentify(ids)) { mgSel.clear(); mgSync(); setTimeout(() => { if ($('#mg-body')) afterMutation(); }, 8000); }
    return;
  }
  if (action === 'hq') {
    const sel = mgData.rows.filter((r) => mgSel.has(r.id));
    if (!(await confirmHQ(ids, sel.some((r) => 'art_low' in r) ? sel.filter((r) => r.art_low).length : null))) return;
    if (await runHQ(ids)) { mgSel.clear(); mgSync(); setTimeout(() => { if ($('#mg-body')) afterMutation(); }, 8000); }
    return;
  }
  const sel = mgData.rows.filter((r) => mgSel.has(r.id));
  const body = { action, ids };
  if (action === 'merge') {
    const kind = sel[0].kind;
    const cands = mgData.rows.filter((r) => r.kind === kind && !mgSel.has(r.id) && !r.ignored).sort((a, b) => (b.total_secs || 0) - (a.total_secs || 0));
    const into = await pickGame(`Merge ${plural(ids.length, 'game')} into…`, cands);
    if (!into) return;
    body.into = into;
  }
  if (action === 'tag' || action === 'untag') {
    const own = [...new Set(sel.flatMap((r) => r.tags || []))];
    const tag = await askTag(action === 'tag' ? `Tag ${plural(ids.length, 'game')}` : `Remove a tag from ${plural(ids.length, 'game')}`, 'Preview', action === 'untag' ? own : undefined);
    if (!tag) return;
    body.tag = tag;
  }
  const title = action === 'merge' ? `Merge into ${mgData.rows.find((r) => r.id === body.into)?.name || body.into}` : `${BULK_LABEL[action]}: ${plural(ids.length, 'game')}${body.tag ? ` · “${body.tag}”` : ''}`;
  await previewApply('/api/bulk', body, { title, verb: BULK_LABEL[action], danger: action === 'merge' || action === 'ignore', done: () => { mgSel.clear(); tagList = null; afterMutation(); } });
}

// Rules ----------------------------------------------------------------
const RULE_KINDS = [['merge', 'Merge into'], ['ignore', 'Ignore'], ['hide', 'Hide'], ['tag', 'Tag']];
function ruleTargetHTML(kind) {
  if (kind === 'merge') return `<select class="field sm" id="rule-target" aria-label="Merge target"><option value="">Pick a game…</option>${[...mgData.rows].sort((a, b) => a.name.localeCompare(b.name)).map((a) => `<option value="${esc(a.id)}">${esc(a.name)}</option>`).join('')}</select>`;
  if (kind === 'tag') return '<input class="field sm" id="rule-target" maxlength="40" placeholder="Tag" aria-label="Tag to add">';
  return '';
}
function rulesHTML() {
  const rules = mgData.rules;
  if (rules == null) return '<div class="empty">Rules need a newer pb-track server.</div>';
  const list = rules.length ? `<div class="tbl-wrap"><table class="tbl xtbl"><thead><tr><th>Rule</th><th>Target</th><th class="r">Hits</th><th>Applied</th><th data-w>On</th><th data-w></th></tr></thead><tbody>
    ${rules.map((r) => `<tr class="${r.enabled ? '' : 'ignored'}"><td><span class="badge">${esc(r.kind)}</span> <code class="mono">${esc(r.pattern)}</code></td>
      <td>${esc(r.target_name || r.target || '—')}</td><td class="r">${nf.format(r.hits || 0)}</td><td class="muted">${esc(r.applied_label || 'never')}</td>
      <td data-w><label class="toggle"><input type="checkbox" data-rule-en="${esc(r.id)}" ${r.enabled ? 'checked' : ''} aria-label="Rule ${esc(r.pattern)} enabled"><span class="sw"></span></label></td>
      <td class="r" data-w><button type="button" class="btn icon sm ghost danger" data-rule-del="${esc(r.id)}" aria-label="Delete rule ${esc(r.pattern)}">${icon('trash')}</button></td></tr>`).join('')}</tbody></table></div>`
    : '<div class="empty"><b>No rules yet</b>A rule acts on every game whose key or name matches, now and when new games are found.</div>';
  const kind = prefs.get('ruleKind', 'ignore');
  return `${list}<div class="rule-form" data-w>
      <select class="field sm" id="rule-kind" aria-label="Rule kind">${RULE_KINDS.map(([k, l]) => `<option value="${k}" ${k === kind ? 'selected' : ''}>${l}</option>`).join('')}</select>
      <input class="field sm mono" id="rule-pat" placeholder="glob, e.g. *crashhandler*" aria-label="Pattern (case-insensitive glob over key and name)">
      <span id="rule-tw">${ruleTargetHTML(kind)}</span>
      <button type="button" class="btn sm" id="rule-add">Add rule</button><span class="grow"></span>
      <button type="button" class="btn sm" id="rules-apply">Preview &amp; apply rules</button></div>`;
}

// Ops log --------------------------------------------------------------
function opsHTML() {
  const ops = mgData.ops;
  if (ops == null) return '<div class="empty">The operations log needs a newer pb-track server.</div>';
  if (!ops.length) return '<div class="empty"><b>No operations yet</b>Bulk changes show up here, with Undo.</div>';
  return `<div class="oplist">${ops.map((o) => `<div class="op ${o.undone_at_label ? 'undone' : ''}"><div class="op-t"><b>${esc(o.summary || o.action)}</b>
      <span class="faint">${esc(joinS(o.at_label, o.action, o.snapshot ? `snapshot ${o.snapshot}` : null))}</span></div>
      ${o.undone_at_label ? `<span class="badge">undone ${esc(o.undone_at_label)}</span>` : o.can_undo ? `<button type="button" class="btn sm" data-w data-undo="${esc(o.id)}">${icon('undo')}Undo</button>` : '<span class="faint">no undo</span>'}</div>`).join('')}</div>`;
}

// Database -------------------------------------------------------------
async function loadDbPanel() {
  const el = $('#mg-db');
  if (!el) return;
  const d = await apiSoft('/api/db/status');
  if (!$('#mg-db')) return;
  if (!d) { el.innerHTML = '<div class="empty"><b>Database status unavailable</b>Needs a newer pb-track server.</div>'; return; }
  const c = d.counts || {};
  const kv = (k, v) => (v == null || v === '' ? '' : `<div><dt>${k}</dt><dd>${v}</dd></div>`);
  const bk = d.backups || [];
  el.innerHTML = `<dl class="kv">${kv('File', `<code class="mono">${esc(d.path)}</code>`)}${kv('Size', esc(joinS(fmtBytes(d.size), d.wal_size ? `WAL ${fmtBytes(d.wal_size)}` : null)))}
      ${kv('Schema', esc(joinS(d.schema != null ? `v${d.schema}` : null, d.sqlite_version ? `SQLite ${d.sqlite_version}` : null)))}
      ${kv('Rows', esc(joinS(c.games != null ? plural(c.games, 'game') : null, c.sessions != null ? plural(c.sessions, 'session') : null, c.roblox_sessions != null ? `${nf.format(c.roblox_sessions)} Roblox` : null, c.server_sessions != null ? `${nf.format(c.server_sessions)} server` : null, c.telemetry_rows != null ? `${nf.format(c.telemetry_rows)} telemetry` : null)))}
      ${kv('Last backup', esc(d.last_backup_label || 'none yet'))}${kv('Schedule', esc(d.backup_enabled === false ? 'weekly backups off' : joinS(d.interval_days ? `every ${plural(d.interval_days, 'day')}` : null, d.keep ? `keep ${d.keep}` : null)))}</dl>
    <div class="btn-row"><button type="button" class="btn sm" id="db-verify">${icon('check')}Verify</button><button type="button" class="btn sm" data-w id="db-backup">${icon('db')}Back up now</button></div>
    <div id="db-verify-out">${verifyHTML()}</div>
    ${bk.length ? `<details class="bk"><summary>${plural(bk.length, 'backup')}</summary><table class="tbl"><tbody>${bk.map((b) => `<tr><td class="mono">${esc(b.name)}</td><td><span class="badge">${esc(b.kind)}</span></td><td class="r">${fmtBytes(b.size)}</td><td class="muted">${esc(b.at_label)}</td></tr>`).join('')}</tbody></table></details>` : ''}`;
}

function verifyHTML() {
  const v = mgVerify;
  if (!v) return '';
  const integ = v.integrity === 'ok' ? 'integrity ok' : `${(v.integrity || []).length} integrity problem(s)`;
  const orph = Object.entries(v.orphans || {}).filter(([, n]) => n > 0);
  return `<div class="verify ${v.ok ? 'ok' : 'bad'}"><b>${v.ok ? 'Database looks healthy' : 'Problems found'}</b><span class="faint">${esc(joinS(integ, `${(v.foreign_keys || []).length} foreign-key issue(s)`, orph.length ? orph.map(([t, n]) => `${n} orphan ${t}`).join(', ') : 'no orphans', v.checked_label))}</span>
    ${Array.isArray(v.integrity) ? v.integrity.slice(0, 8).map((x) => `<div class="mono faint">${esc(x)}</div>`).join('') : ''}${(v.foreign_keys || []).slice(0, 8).map((x) => `<div class="mono faint">${esc(typeof x === 'string' ? x : JSON.stringify(x))}</div>`).join('')}</div>`;
}

// Import & export --------------------------------------------------------
function impHTML() {
  const r = impResult;
  if (!r) return impFile ? `<div class="faint">${esc(impFile.name)} · ${fmtBytes(impFile.size)}</div>` : '';
  if (r.busy) return `<div class="perf-loading"><span class="spin"></span>${esc(r.busy)}</div>`;
  if (r.error) return `<div class="warnbox">${esc(r.error)}</div>`;
  const m = r.manifest || {}, inc = r.incoming || {}, cur = r.current || {};
  const row = (k, a, b, f = (x) => (x == null ? '—' : nf.format(x))) => `<tr><td>${k}</td><td class="r">${f(a)}</td><td class="r">${f(b)}</td></tr>`;
  const hr = (x) => (x == null ? '—' : `${fmt1(x)}h`);
  const about = joinS(m.app_version ? `pb-track ${m.app_version}` : null, m.schema != null ? `schema v${m.schema}` : null, m.files != null ? plural(m.files, 'file') : null);
  return `<div class="imp">
    <div class="faint"${about ? ` data-tip="${esc(about)}"` : ''}>${esc(joinS(impFile?.name, m.created_label ? `made ${m.created_label}` : null, m.media_files != null ? `${nf.format(m.media_files)} images` : null))}</div>
    <table class="tbl"><thead><tr><th></th><th class="r">In bundle</th><th class="r">Here now</th></tr></thead><tbody>${row('Games', inc.games, cur.games)}${row('Sessions', inc.sessions, cur.sessions)}${row('Hours', inc.hours, cur.hours, hr)}</tbody></table>
    ${(r.warnings || []).length ? `<div class="warnbox">${r.warnings.map((w) => `<div>${esc(w)}</div>`).join('')}</div>` : ''}
    ${r.dry_run ? `<div class="btn-row"><span class="faint">Dry run · nothing changed yet · mode <b>${esc(r.mode)}</b></span><span class="grow"></span><button type="button" class="btn sm ${r.mode === 'replace' ? 'danger-solid' : 'primary'}" id="imp-apply">Apply import</button></div>`
      : `<div class="verify ok"><b>Imported</b><span class="faint">${esc(joinS((r.applied || []).join(', '), r.backup ? `previous data saved as ${r.backup}` : null))}</span></div>`}</div>`;
}

async function bundleImport(dry) {
  const q = new URLSearchParams({ mode: prefs.get('impMode', 'merge'), config: $('#imp-config')?.checked === false ? '0' : '1', media: $('#imp-media')?.checked === false ? '0' : '1' });
  // The dry run never forces, so the server reports a bundle with fewer sessions as a warning;
  // force=1 is only sent for the apply the user has confirmed.
  if (dry) q.set('dry_run', '1');
  q.set('force', dry ? '0' : '1');
  return api('/api/bundle/import?' + q, { method: 'POST', headers: { 'Content-Type': 'application/x-tar' }, body: impFile });
}

function drawImp() { const el = $('#imp-out'); if (el) el.innerHTML = impHTML(); }

async function runImport(dry) {
  if (!impFile) return;
  impResult = { busy: dry ? 'Uploading and checking the bundle…' : 'Importing…' };
  drawImp();
  try { impResult = await bundleImport(dry); } catch (e) { impResult = { error: e.status === 404 ? 'Import needs a newer pb-track server.' : e.message }; }
  drawImp();
  if (!dry && impResult && !impResult.error) { toast('Import finished'); swrCache.clear(); gamesCache = null; }
}

/** " · 12 icons, 8 covers, 10 banners cached" from /api/manage `media`: an object {icon, cover, banner}, or an older [icons, banners] / [icons, covers, banners] array. */
function mediaHint(md) {
  if (!md) return '';
  const o = Array.isArray(md) ? (md.length >= 3 ? { icon: md[0], cover: md[1], banner: md[2], logo: md[3] } : { icon: md[0], banner: md[1] }) : md;
  const parts = [['icon', 'icons'], ['cover', 'covers'], ['banner', 'banners'], ['logo', 'logos']].filter(([k]) => o[k] != null).map(([k, w]) => `${nf.format(o[k])} ${w}`);
  return parts.length ? ` · ${parts.join(', ')} cached` : '';
}

const IMP_HINT = { replace: 'Replace swaps the whole database (a snapshot is kept).', merge: 'Merge adds games and sessions that are not here yet.' };

async function viewManage() {
  const m = await swr('/api/manage', 20000);
  const rows = [...(m.apps || []).map((a) => ({ ...a, kind: 'app' })), ...(m.roblox || []).map((a) => ({ ...a, kind: 'roblox' }))];
  const [rules, ops] = await Promise.all([
    m.rules !== undefined ? m.rules : apiSoft('/api/rules').then((r) => r?.rules ?? null),
    m.ops !== undefined ? m.ops : apiSoft('/api/ops').then((r) => r?.ops ?? null),
  ]);
  mgData = { ...m, rows, rules, ops };
  for (const id of [...mgSel]) if (!rows.some((r) => r.id === id)) mgSel.delete(id);
  const kind = prefs.get('mgKind', '');
  const mode = prefs.get('impMode', 'merge');
  return `<div class="page-head"><div><h1>Manage</h1><div class="sub">${RO() ? 'Read-only mirror: manage games on your desktop.' : 'Rename, ignore, hide, merge and tag what pb-track discovered. Bulk changes can be undone.'}</div></div>
      <div class="export-row"><button type="button" class="btn" data-w id="media-refresh">${icon('refresh')}Fetch missing artwork</button></div></div>
    <div class="card xcard-box mg-card">
      <div class="mg-tools"><input class="field" type="search" id="mg-q" placeholder="Search name, executable, tag…" value="${esc(prefs.get('mgQ', ''))}" aria-label="Search games">
        <select class="field" id="mg-kind" aria-label="Kind"><option value="">Everything</option><option value="app" ${kind === 'app' ? 'selected' : ''}>Executables</option><option value="roblox" ${kind === 'roblox' ? 'selected' : ''}>Roblox experiences</option></select>
        <span class="hint">${plural(rows.length, 'entry', 'entries')}${mediaHint(m.media)}</span></div>
      <div class="fchips" id="mg-chips" role="group" aria-label="Filters">${mgChips()}</div>
      <div id="mg-body">${mgTable()}</div></div>
    <div class="bulkbar" id="mg-bar"></div>
    <div class="grid-2 even section">
      <div class="card xcard-box"><div class="ch-head"><div><h3>Rules</h3><div class="ch-sub">Glob patterns that merge, ignore, hide or tag games automatically</div></div></div><div id="mg-rules">${rulesHTML()}</div></div>
      <div class="card xcard-box"><div class="ch-head"><div><h3>Recent operations</h3></div></div><div id="mg-ops">${opsHTML()}</div></div>
    </div>
    <div class="grid-2 even section">
      <div class="card xcard-box"><div class="ch-head"><div><h3>Database</h3></div></div><div id="mg-db"><div class="perf-loading"><span class="spin"></span>Loading…</div></div></div>
      <div class="card xcard-box"><div class="ch-head"><div><h3>Import and export</h3></div></div>
        <div class="set-row"><span class="set-l"><b>State bundle</b><span class="faint">Database, config and baseline, optionally the artwork cache (.tar)</span></span>
          <span class="set-in btns"><a class="btn sm" href="/api/bundle/export?media=1" download>${icon('download')}With artwork</a><a class="btn sm" href="/api/bundle/export?media=0" download>${icon('download')}Without</a></span></div>
        <div class="set-row"><span class="set-l"><b>Sessions and games</b><span class="faint">CSV for spreadsheets, JSON for everything</span></span>
          <span class="set-in btns"><a class="btn sm" href="/api/export.csv" download>${icon('download')}CSV</a><a class="btn sm" href="/api/export.json" download>${icon('download')}JSON</a></span></div>
        <div data-w><div class="set-row"><span class="set-l"><b>Import a bundle</b><span class="faint">Checked first (dry run); nothing changes until you confirm</span></span>
          <span class="set-in btns"><div class="seg sm" id="imp-mode" role="group" aria-label="Import mode"><button type="button" data-imp="merge" class="${mode === 'merge' ? 'on' : ''}" aria-pressed="${mode === 'merge'}">Merge</button><button type="button" data-imp="replace" class="${mode === 'replace' ? 'on' : ''}" aria-pressed="${mode === 'replace'}">Replace</button></div>
          <button type="button" class="btn sm" id="imp-pick">${icon('upload')}Choose .tar…</button><input type="file" id="imp-file" accept=".tar,application/x-tar" hidden></span></div>
          <div class="imp-opts"><label class="toggle"><input type="checkbox" id="imp-config" checked><span class="sw"></span>Settings</label><label class="toggle"><input type="checkbox" id="imp-media" checked><span class="sw"></span>Artwork</label>
            <span class="faint" id="imp-hint">${IMP_HINT[mode]}</span></div>
          <div id="imp-out">${impHTML()}</div></div>
      </div>
    </div>`;
}

afterRender.manage = () => {
  const page = $('#main .page');
  const redraw = () => { $('#mg-body').innerHTML = mgTable(); $('#mg-chips').innerHTML = mgChips(); mgSync(); };
  mgSync();
  loadDbPanel();
  const saveAlias = async (inp) => {
    const v = inp.value.trim();
    if (v === inp.dataset.orig || RO()) return;
    try { await post('/api/games/alias', { id: inp.dataset.alias, name: v || null }); inp.dataset.orig = v; gamesCache = null; toast(v ? `Renamed to “${v}”` : 'Alias removed'); } catch (e) { toast(e.message, true); inp.value = inp.dataset.orig; }
  };
  page.addEventListener('focusout', (e) => { if (e.target.matches('[data-alias]')) saveAlias(e.target); });
  page.addEventListener('keydown', (e) => {
    const t = e.target;
    if (t.matches('[data-alias]')) { if (e.key === 'Enter') t.blur(); if (e.key === 'Escape') { t.value = t.dataset.orig; t.blur(); } }
    if (t.matches('[data-mgsort]') && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); t.click(); }
  });
  $('#mg-q').addEventListener('input', (e) => { prefs.set('mgQ', e.target.value); redraw(); });
  $('#mg-kind').addEventListener('change', (e) => { prefs.set('mgKind', e.target.value); redraw(); });
  page.addEventListener('click', async (e) => {
    const t = e.target;
    const f = t.closest('[data-mgf]');
    if (f) { prefs.set('mgF', f.dataset.mgf); redraw(); return; }
    const s = t.closest('[data-mgsort]');
    if (s) {
      const st = prefs.get('mgSort', { k: 'total_secs', d: -1 });
      prefs.set('mgSort', st.k === s.dataset.mgsort ? { k: st.k, d: -st.d } : { k: s.dataset.mgsort, d: s.dataset.mgsort === 'name' || s.dataset.mgsort === 'launcher' ? 1 : -1 });
      $('#mg-body').innerHTML = mgTable(); mgSync();
      $(`[data-mgsort="${s.dataset.mgsort}"]`)?.focus();
      return;
    }
    const cb = t.closest('[data-mgsel]');
    if (cb) {
      const vis = $$('[data-mgsel]');
      if (e.shiftKey && mgLast) {
        const a = vis.findIndex((x) => x.dataset.mgsel === mgLast), b = vis.indexOf(cb);
        if (a >= 0 && b >= 0) vis.slice(Math.min(a, b), Math.max(a, b) + 1).forEach((x) => { if (cb.checked) mgSel.add(x.dataset.mgsel); else mgSel.delete(x.dataset.mgsel); });
      }
      if (cb.checked) mgSel.add(cb.dataset.mgsel); else mgSel.delete(cb.dataset.mgsel);
      mgLast = cb.dataset.mgsel;
      mgSync();
      return;
    }
    if (t.closest('#mg-all')) { $$('[data-mgsel]').forEach((x) => { if (t.checked) mgSel.add(x.dataset.mgsel); else mgSel.delete(x.dataset.mgsel); }); mgSync(); return; }
    if (t.closest('[data-bulk-clear]')) { mgSel.clear(); mgSync(); return; }
    const bk = t.closest('[data-bulk]');
    if (bk && !bk.disabled) { mgBulk(bk.dataset.bulk); return; }
    const del = t.closest('[data-rule-del]');
    if (del) {
      if (!(await modal({ title: 'Delete this rule?', body: '<p class="faint">Games it already changed stay as they are.</p>', ok: 'Delete', danger: true }))) return;
      try { await api(`/api/rules/${encodeURIComponent(del.dataset.ruleDel)}`, { method: 'DELETE' }); toast('Rule deleted'); afterMutation(); } catch (err) { toast(err.message, true); }
      return;
    }
    if (t.closest('#rule-add')) {
      const kind = $('#rule-kind').value, pattern = $('#rule-pat').value.trim(), target = $('#rule-target')?.value.trim() || null;
      if (!pattern) { $('#rule-pat').focus(); toast('Type a pattern first', true); return; }
      if ((kind === 'merge' || kind === 'tag') && !target) { $('#rule-target').focus(); toast(kind === 'merge' ? 'Pick the game to merge into' : 'Type the tag', true); return; }
      try { await post('/api/rules', { kind, pattern, target }); toast('Rule added · preview to apply it now'); afterMutation(); } catch (err) { toast(err.message, true); }
      return;
    }
    if (t.closest('#rules-apply')) { previewApply('/api/rules/apply', {}, { title: 'Apply rules now', verb: 'Apply rules', done: afterMutation }); return; }
    const u = t.closest('[data-undo]');
    if (u && !u.disabled) {
      u.disabled = true;
      try { await post(`/api/ops/${encodeURIComponent(u.dataset.undo)}/undo`, {}); toast('Undone'); afterMutation(); } catch (err) { toast(err.message, true); u.disabled = false; }
      return;
    }
    if (t.closest('#media-refresh')) {
      try { await post('/api/artwork/refresh', { ids: null, force: false }); } catch (err) {
        if (err.status !== 404) { toast(err.message, true); return; }
        try { await post('/api/media/refresh', {}); } catch (err2) { toast(err2.message, true); return; }
      }
      toast('Fetching missing artwork in the background…');
      return;
    }
    const vb = t.closest('#db-verify');
    if (vb) {
      vb.disabled = true;
      try { mgVerify = await post('/api/db/verify', {}); $('#db-verify-out').innerHTML = verifyHTML(); } catch (err) { toast(err.message, true); }
      vb.disabled = false;
      return;
    }
    const bb = t.closest('#db-backup');
    if (bb) {
      bb.disabled = true;
      try { const r = await post('/api/db/backup', {}); toast(`Backup saved${r.name ? ` as ${r.name}` : ''}`); loadDbPanel(); } catch (err) { toast(err.message, true); bb.disabled = false; }
      return;
    }
    const im = t.closest('[data-imp]');
    if (im) {
      prefs.set('impMode', im.dataset.imp);
      $$('#imp-mode [data-imp]').forEach((x) => { x.classList.toggle('on', x === im); x.setAttribute('aria-pressed', String(x === im)); });
      $('#imp-hint').textContent = IMP_HINT[im.dataset.imp];
      if (impFile) runImport(true);
      return;
    }
    if (t.closest('#imp-pick')) { $('#imp-file').value = ''; $('#imp-file').click(); return; }
    if (t.closest('#imp-apply')) {
      const replace = prefs.get('impMode', 'merge') === 'replace';
      const ok = await modal({
        title: replace ? 'Replace all data with this bundle?' : 'Merge this bundle?', ok: replace ? 'Replace' : 'Merge', danger: replace,
        body: `${(impResult?.warnings || []).length ? `<div class="warnbox">${impResult.warnings.map((w) => `<div>${esc(w)}</div>`).join('')}</div>` : ''}<p>${replace ? 'The whole database here is replaced by the bundle.' : 'Games and sessions not already here are added.'} A pre-import snapshot is saved first, so this can be rolled back from the backups.</p>`,
      });
      if (ok) runImport(false);
    }
  });
  page.addEventListener('change', async (e) => {
    const t = e.target;
    if (t.id === 'rule-kind') { prefs.set('ruleKind', t.value); $('#rule-tw').innerHTML = ruleTargetHTML(t.value); return; }
    if (t.matches('[data-rule-en]')) {
      try { await post(`/api/rules/${encodeURIComponent(t.dataset.ruleEn)}`, { enabled: t.checked }); toast(t.checked ? 'Rule on' : 'Rule off'); t.closest('tr').classList.toggle('ignored', !t.checked); } catch (err) { toast(err.message, true); t.checked = !t.checked; }
      return;
    }
    if (t.id === 'imp-file') { impFile = t.files[0] || null; impResult = null; if (impFile) runImport(true); }
    if (t.id === 'imp-config' || t.id === 'imp-media') { if (impFile) runImport(true); }
  });
};

// ---------- settings ----------
let settingsCache = null;

/** Save indicator in the settings header: idle | saving | wait | ok | err. */
function setSaveState(state, msg) {
  const el = $('#save-state');
  if (!el) return;
  el.className = `save-state ${state}`;
  el.textContent = msg;
}

const METRIC_LABELS = {
  live_fps: ['Live FPS', 'Rolling FPS on the Overview card'], avg_fps: ['Average FPS', ''], median_fps: ['Mid (median) FPS', ''],
  high_fps: ['High FPS (p99)', ''], p1_low: ['1% low', ''], p01_low: ['0.1% low', 'Exact once the MangoHud summary is ingested'],
  frametime: ['Frame time', 'Average and p99'], session_chart: ['Session timeline chart', 'FPS / frame time / load over a session'],
  cpu_pct: ['CPU load', 'Game process share'], cpu_mhz: ['CPU clock', ''], cpu_temp: ['CPU temperature', ''], cpu_power: ['CPU power', 'RAPL or MangoHud'],
  gpu_pct: ['GPU load', ''], gpu_mhz: ['GPU clocks', 'Core and memory'], gpu_temp: ['GPU temperature', ''], gpu_power: ['GPU power', ''],
  game_ram: ['Game RAM', 'Resident memory of the game'], sys_ram: ['System RAM', 'Percent of total'], vram: ['VRAM', ''],
  patch_badges: ['Driver / Proton tags', 'Tags and comparisons by driver, kernel and runtime'],
};
const SOURCE_LABELS = {
  steam: ['Steam', 'Native and Proton games started by Steam'], wine: ['Wine / Proton', 'Any Windows .exe under Wine or Proton'],
  epic: ['Epic Games', 'EGL inside a prefix, Heroic or Legendary'], heroic_lutris: ['Heroic & Lutris', 'Runners and their playtime files'],
  flatpak_sober: ['Flatpak & Sober', 'Flatpak games, and Roblox through Sober'], native: ['Native Linux', 'Listed in native_games, or started by Heroic/Lutris'],
  track_roblox: ['Roblox experiences', 'Per-experience time from Sober logs'],
};

const sw = (sec, key, on, label, hint = '') => `<label class="set-row toggle-row"><span class="set-l"><b>${esc(label)}</b>${hint ? `<span class="faint">${esc(hint)}</span>` : ''}</span>
  <span class="toggle"><input type="checkbox" data-set="${sec}.${key}" ${on ? 'checked' : ''}><span class="sw"></span></span></label>`;
// Limits come from the server (wider in Poweruser mode); the arguments are fallbacks.
const numRow = (sec, key, v, label, hint, min, max, unit = '') => {
  const L = settingsCache?.limits?.[`${sec}.${key}`];
  if (L) [min, max] = L;
  return `<label class="set-row"><span class="set-l"><b>${esc(label)}</b>${hint ? `<span class="faint">${esc(hint)}</span>` : ''}</span>
  <span class="set-in"><input class="field num" type="number" data-set="${sec}.${key}" data-num value="${esc(v ?? '')}" min="${min}" max="${max}" data-tip="${esc(`${nf.format(min)} – ${nf.format(max)}${PU() ? ' (Poweruser limits)' : ''}`)}">${unit ? `<span class="faint">${unit}</span>` : ''}</span></label>`;
};
const fmtBytes = (b) => (b >= 1 << 30 ? `${fmt1(b / (1 << 30))} GB` : b >= 1 << 20 ? `${fmt1(b / (1 << 20))} MB` : `${Math.round((b || 0) / 1024)} KB`);

async function viewSettings() {
  const s = settingsCache = await api('/api/settings');
  const p = s.polling, so = s.sources, mh = s.mangohud;
  const polls = s.choices.poll_interval_ms.map((v) => `<button class="${v === p.poll_interval_ms ? 'on' : ''}" data-poll="${v}">${v < 1000 ? `${v} ms` : `${v / 1000} s`}</button>`).join('');
  const metrics = Object.keys(METRIC_LABELS).filter((k) => k in (s.metrics || {}))
    .map((k) => sw('metrics', k, s.metrics[k], METRIC_LABELS[k][0], METRIC_LABELS[k][1])).join('');
  const sources = Object.keys(SOURCE_LABELS).map((k) => sw('sources', k, so[k], SOURCE_LABELS[k][0], SOURCE_LABELS[k][1])).join('');
  return `<div class="page-head"><div><h1>Settings</h1><p class="sub">${RO() ? 'Read-only mirror: settings are managed on your desktop.' : `Saved to <code>${esc(s.config_path)}</code> as you change them. The daemon reloads on its next poll.`}</p></div>
      ${RO() ? '' : '<span id="save-state" class="save-state">All changes saved</span>'}</div>
    <div class="settings">
    <section class="card pad set-sec" id="set-ui"><h2>Interface</h2>
      ${sw('ui', 'poweruser', s.ui.poweruser, 'Poweruser mode', 'Wider limits for every threshold below, extra graph series (FPS min, frame-time max, power) and the advanced tuning section.')}
    </section>
    <section class="card pad set-sec" id="set-theme-sec"><h2>Theme</h2>
      <div class="set-row"><span class="set-l"><b>Colors</b><span class="faint" id="set-theme-status">Checking Pywal…</span></span><span class="set-in"><span id="set-theme"></span></span></div>
    </section>
    <section class="card pad set-sec" id="set-export"><h2>Export</h2>
      <div class="set-row"><span class="set-l"><b>Sessions (CSV)</b><span class="faint">One row per session, times in ${esc(s.general.timezone)}. Opens in any spreadsheet.</span></span>
        <span class="set-in btns"><a class="btn" href="/api/export.csv" download>${icon('download')}CSV</a></span></div>
      <div class="set-row"><span class="set-l"><b>Everything (JSON)</b><span class="faint">Games, sessions, historical baseline and performance summaries.</span></span>
        <span class="set-in btns"><a class="btn" href="/api/export.json" download>${icon('download')}JSON</a></span></div>
      <div class="set-row"><span class="set-l"><b>Settings (config.toml)</b><span class="faint">The configuration file as it is now.</span></span>
        <span class="set-in btns"><a class="btn" href="/api/settings/export" download>${icon('download')}config.toml</a></span></div>
      <div class="set-row"><span class="set-l"><b>State bundle (.tar)</b><span class="faint">Database, config (secrets stripped), baseline and optionally the artwork cache. Import it on another machine from Manage → Import and export, or with <code>pb-track bundle import</code>.</span></span>
        <span class="set-in btns"><a class="btn" href="/api/bundle/export?media=1" download>${icon('download')}With artwork</a><a class="btn" href="/api/bundle/export?media=0" download>${icon('download')}Without</a></span></div>
    </section>
    ${artworkSection(s)}
    ${syncSection(s)}
    ${homepageSection()}
    ${s.ui.poweruser ? `<section class="card pad set-sec pu-sec" id="set-power"><h2>${icon('bolt')} Poweruser tuning</h2>
      <p class="faint">Advanced knobs. Threshold limits elsewhere on this page are widened while Poweruser mode is on; log retention keeps its 24-hour floor.</p>
      ${numRow('ui', 'graph_points', s.ui.graph_points, 'Graph resolution', 'Most points drawn per performance graph. 0 draws every stored bucket (~5 s; 30 s after two hours).', 0, 20000, 'pts')}
      ${numRow('ui', 'top_games', s.ui.top_games, 'Top and recent games rows', 'Rows in the Overview lists.', 3, 50, '')}
      ${numRow('ui', 'sessions_page', s.ui.sessions_page, 'Sessions per page', 'Loaded at a time on the Sessions page.', 25, 1000, '')}
      ${sw('mangohud', 'roblox_fps_clamp', mh.roblox_fps_clamp, 'Clamp Roblox FPS to its frame cap', 'Sober logs contain unthrottled menu and loading bursts. On: averages are clamped to the detected cap. Off: every frame counts (applies to new sessions and re-ingested logs).')}
    </section>` : ''}
    <section class="card pad set-sec" id="set-general"><h2>General and branding</h2>
      <label class="set-row"><span class="set-l"><b>Dashboard title</b><span class="faint">Shown in the sidebar and browser tab. Empty uses “pb-track”.</span></span>
        <span class="set-in"><input class="field" type="text" maxlength="60" data-set="general.title" value="${esc(s.general.title || '')}" placeholder="pb-track"></span></label>
      <div class="set-row"><span class="set-l"><b>Daemon</b><span class="faint" id="st-daemon">Checking…</span></span><span class="set-in" id="st-daemon-badge"></span></div>
      <div class="set-row"><span class="set-l"><b>systemd service</b><span class="faint" id="st-systemd">Checking…</span></span><span class="set-in" id="st-systemd-badge"></span></div>
      <div class="set-row"><span class="set-l"><b>Configuration</b><span class="faint">Download config.toml, or restore the defaults. Aliases, ignores, the timezone and theme are kept, and the old file is backed up.</span></span>
        <span class="set-in btns"><a class="btn" href="/api/settings/export">${icon('download')}Export</a><button class="btn danger" id="set-reset">Reset to defaults</button></span></div>
    </section>
    <section class="card pad set-sec" id="set-polling"><h2>Polling and filtering</h2>
      <div class="set-row"><span class="set-l"><b>Poll interval</b><span class="faint">How often running games are checked and sampled. 1 s is a good balance.</span></span>
        <span class="set-in"><div class="seg" id="set-poll">${polls}</div></span></div>
      ${numRow('polling', 'hop_merge_secs', p.hop_merge_secs, 'Relaunch merge window', 'A game started again within this time continues the same session.', 0, 3600, 's')}
      ${numRow('polling', 'min_session_secs', p.min_session_secs, 'Minimum session length', 'Shorter sessions are dropped.', 0, 3600, 's')}
      ${numRow('polling', 'sample_secs', p.sample_secs, 'Timeline bucket', 'Seconds per point on the session chart.', 1, 60, 's')}
      ${numRow('polling', 'ingest_interval_secs', p.ingest_interval_secs, 'MangoHud ingestion interval', 'How often finished logs are read into the database.', 10, 3600, 's')}
      ${sw('polling', 'filter_loading', p.filter_loading, 'Filter loading screens and stalls', 'Leave out samples below the FPS floor or above the frame-time ceiling.')}
      ${numRow('polling', 'min_fps', p.min_fps, 'FPS floor', 'Samples below this count as loading.', 0, 60, 'fps')}
      ${numRow('polling', 'max_frametime_ms', p.max_frametime_ms, 'Frame-time ceiling', 'Longer frames count as a stall.', 50, 5000, 'ms')}
      ${numRow('polling', 'trim_secs', p.trim_secs, 'Trim session edges', 'Ignore the first and last seconds of each log (menus, shader compile).', 0, 120, 's')}
    </section>
    <section class="card pad set-sec" id="set-sources"><h2>Tracking sources</h2><p class="faint">Turned-off sources are not tracked. Their past sessions remain.</p>${sources}</section>
    <section class="card pad set-sec" id="set-servers"><h2>Servers and matches</h2><p class="faint">Time on each multiplayer server is kept next to the game's own session, so it never counts twice.</p>
      ${sw('servers', 'track_servers', s.servers.track_servers, 'Track servers', 'Minecraft from logs/latest.log, Source games from console.log (-condebug), others from their connections.')}
      ${sw('servers', 'socket_detection', s.servers.socket_detection, 'Detect from network connections', 'For games without a log to read. Loopback, broadcast, DNS and HTTP(S) are ignored.')}
      ${numRow('servers', 'min_secs', s.servers.min_secs, 'Minimum connection time', 'A connection must stay up this long before it counts as a server.', 5, 600, 's')}
      ${sw('servers', 'resolve_names', s.servers.resolve_names, 'Look up server names', 'Reverse DNS, and Steam’s server query sent to the server you are on.')}
      ${s.servers.ignore.length ? `<div class="set-row"><span class="set-l"><b>Not tracked</b><span class="faint">${esc(s.servers.ignore.join(', '))} · turn back on from the game’s page</span></span></div>` : ''}
    </section>
    <section class="card pad set-sec" id="set-metrics"><h2>Telemetry and metric visibility</h2>
      ${sw('telemetry', 'enabled', s.telemetry.enabled, 'Collect telemetry', 'FPS, load, clocks, temperatures and memory while a game runs.')}
      <div class="set-grid">${metrics}</div></section>
    <section class="card pad set-sec" id="set-mango"><h2>MangoHud</h2>
      <label class="set-row"><span class="set-l"><b>Log folder</b><span class="faint">Empty searches ${esc(mh.folders.slice(0, 2).join(', '))} and similar.</span></span>
        <span class="set-in"><input class="field" type="text" data-set="mangohud.folder" value="${esc(mh.folder || '')}" placeholder="~/mangohud"></span></label>
      ${numRow('mangohud', 'log_interval_ms', mh.log_interval_ms, 'Log interval', 'MangoHud log_interval. 100 ms gives accurate lows.', 0, 10000, 'ms')}
      ${sw('mangohud', 'invisible', mh.invisible, 'Invisible overlay', 'Write alpha=0 so MangoHud logs without drawing on screen.')}
      <div class="set-row"><span class="set-l"><b>MangoHud.conf</b><span class="faint" id="st-mconf">Checking…</span></span>
        <span class="set-in btns"><span id="st-mconf-badge"></span><button class="btn" id="set-mapply">Apply helper settings</button></span></div>
      ${sw('mangohud', 'auto_cleanup', mh.auto_cleanup, 'Auto-clean old logs', 'Delete a CSV only after its session is stored in the database and the file is older than the retention period (at least 24 h).')}
      ${numRow('mangohud', 'retention_hours', mh.retention_hours, 'Keep logs for', 'Minimum 24 hours.', 24, 8760, 'h')}
      <div class="set-row"><span class="set-l"><b>Log storage</b><span class="faint" id="st-storage">Checking…</span></span>
        <span class="set-in btns"><button class="btn" id="set-ingest">${icon('refresh')}Ingest now</button></span></div>
      ${sw('mangohud', 'auto_fetch_art', mh.auto_fetch_art, 'Fetch cover art automatically', 'Download icons and banners for new games.')}
      <div class="set-row"><span class="set-l"><b>Store playtime</b><span class="faint">Import playtime that Heroic and Lutris recorded before pb-track ran.</span></span>
        <span class="set-in btns"><button class="btn" id="set-stores">${icon('download')}Import now</button></span></div>
    </section></div>`;
}

function artworkSection(s) {
  const a = s.artwork;
  if (!a) return `<section class="card pad set-sec" id="set-art"><h2>Artwork</h2><p class="faint">Artwork settings need a newer pb-track server.</p></section>`;
  return `<section class="card pad set-sec" id="set-art"><h2>Artwork</h2><p class="faint">Icons, covers and banners are cached locally and served by pb-track; the browser never contacts an image host.</p>
    ${sw('artwork', 'remote', a.remote, 'Download artwork', 'Let the server fetch Roblox thumbnails, Steam store art and SteamGridDB images. Off: local files only (Steam library cache, Lutris, Heroic, Flatpak).')}
    ${sw('artwork', 'steam_cdn', a.steam_cdn, 'Steam store art', 'Covers and banners for Steam games (needs downloads on).')}
    ${sw('artwork', 'fetch_genres', a.fetch_genres, 'Fetch genres', 'Tags from the Roblox games API and the Steam store (needs downloads on).')}
    ${numRow('artwork', 'retry_days', a.retry_days, 'Retry missing images after', 'A missing image is not looked up again sooner, unless you re-pull it.', 1, 365, 'days')}
    <div class="set-row"><span class="set-l"><b>SteamGridDB</b><span class="faint">High-resolution banners, covers and logos. Set <code>steamgriddb_api_key</code> under <code>[artwork]</code> in config.toml; the key is never shown here.</span></span>
      <span class="set-in btns"><span id="st-sgdb"></span><button type="button" class="btn" data-w id="art-hq">Re-pull low-res art in HQ</button></span></div>
    <div class="set-row" id="set-ident" hidden><span class="set-l"><b>Game info</b><span class="faint">Matches games to the Steam store for a description and a store link, when downloads are on. <span id="st-ident"></span></span></span>
      <span class="set-in btns"><button type="button" class="btn" data-w id="ident-run">Identify games now</button></span></div>
    <div class="set-row"><span class="set-l"><b>Cache</b><span class="faint" id="st-art">Checking…</span></span>
      <span class="set-in btns"><button type="button" class="btn" id="art-missing">${icon('download')}Fetch missing now</button><button type="button" class="btn" id="art-all">${icon('refresh')}Re-pull all</button></span></div>
  </section>`;
}

function syncSection(s) {
  const y = s.sync;
  if (!y) return '';
  const mode = y.mode || 'off';
  const modes = [['off', 'Off'], ['push', 'Push (desktop agent)'], ['receive', 'Receive (server)']];
  return `<section class="card pad set-sec" id="set-sync"><h2>Sync</h2><p class="faint">Run pb-track on a server (e.g. a Proxmox LXC or Docker) and let this desktop push its data there. The server dashboard is a read-only mirror.</p>
    <div class="set-row"><span class="set-l"><b>Mode</b><span class="faint">Push sends data from this machine; Receive accepts pushes from a desktop.</span></span>
      <span class="set-in"><div class="seg" id="set-sync-mode" role="group" aria-label="Sync mode">${modes.map(([v, l]) => `<button type="button" data-sync="${v}" class="${v === mode ? 'on' : ''}" aria-pressed="${v === mode}">${l}</button>`).join('')}</div></span></div>
    <label class="set-row"><span class="set-l"><b>Server URL</b><span class="faint">Where to push, e.g. http://pb-track.lan:7842 (push mode).</span></span>
      <span class="set-in"><input class="field" type="url" data-set="sync.server_url" value="${esc(y.server_url || '')}" placeholder="http://pb-track.lan:7842" autocomplete="off"></span></label>
    <div class="set-row"><span class="set-l"><b>Token</b><span class="faint">Shared secret, the same on both sides. Never shown again once saved. PB_TRACK_SYNC_TOKEN overrides it.</span></span>
      <span class="set-in"><span class="badge ${y.token_set ? 'ok' : 'warn'}">${y.token_set ? 'set' : 'not set'}</span>
        <input class="field" type="password" id="set-token" autocomplete="new-password" placeholder="${y.token_set ? 'type to replace' : 'not set'}" aria-label="Sync token">
        <button type="button" class="btn" id="set-token-save">Save</button>${y.token_set ? '<button type="button" class="btn ghost" id="set-token-clear">Clear</button>' : ''}</span></div>
    ${numRow('sync', 'interval_secs', y.interval_secs, 'Full push every', 'Database snapshot interval (push mode).', 60, 86400, 's')}
    ${numRow('sync', 'live_secs', y.live_secs, 'Live status every', 'While a game runs; idle pushes once a minute.', 2, 300, 's')}
    <div class="set-row"><span class="set-l"><b>Status</b><span class="faint" id="st-sync">Checking…</span></span><span class="set-in" id="st-sync-badge"></span></div>
  </section>`;
}

function homepageSnippet() {
  const o = location.origin;
  return `- Gaming:
    - pb-track:
        href: ${o}/
        description: Playtime tracker
        icon: mdi-gamepad-variant
        widget:
          type: customapi
          url: ${o}/api/homepage
          refreshInterval: 30000
          mappings:
            - field: status
              label: Status
            - field: game
              label: Playing
            - field: today
              label: Today
            - field: week
              label: This week`;
}

function homepageSection() {
  const url = `${location.origin}/api/homepage`;
  return `<section class="card pad set-sec" id="set-homepage"><h2>Homepage widget</h2><p class="faint">Show live status and today’s playtime on a Homepage dashboard with its customapi widget (gethomepage.dev).</p>
    <div class="set-row"><span class="set-l"><b>Summary endpoint</b><span class="faint"><code>${esc(url)}</code> · read-only, no login</span></span>
      <span class="set-in btns"><a class="btn" href="/api/homepage" target="_blank" rel="noopener">${icon('ext')}Open</a><button type="button" class="btn" data-copy="${esc(url)}">${icon('copy')}Copy URL</button></span></div>
    <div class="set-row col"><span class="set-l"><b>services.yaml</b><span class="faint">Paste into Homepage's services.yaml. Fields also include playing_for, streak_days, sessions_today and top_today.</span></span>
      <div class="snip"><pre id="hp-snip">${esc(homepageSnippet())}</pre><button type="button" class="btn sm" data-copy-el="hp-snip">${icon('copy')}Copy</button></div></div>
  </section>`;
}

async function copyText(t) {
  try { await navigator.clipboard.writeText(t); toast('Copied'); return; } catch { /* not a secure context */ }
  const ta = document.createElement('textarea');
  ta.value = t;
  ta.style.position = 'fixed';
  ta.style.opacity = '0';
  document.body.appendChild(ta);
  ta.select();
  try { document.execCommand('copy'); toast('Copied'); } catch { toast('Copy failed: select the text instead', true); }
  ta.remove();
}
document.addEventListener('click', (e) => {
  const c = e.target.closest('[data-copy], [data-copy-el]');
  if (!c) return;
  copyText(c.dataset.copy ?? $(`#${c.dataset.copyEl}`)?.textContent ?? '');
});

/** Settings → Artwork → Game info: shown only when the server reports identification in Manage. */
async function loadIdentStatus() {
  const row = $('#set-ident');
  if (!row) return;
  const m = await apiSoft('/api/manage');
  const rows = m ? [...(m.apps || []), ...(m.roblox || [])].filter((r) => 'identified' in r) : [];
  if (!rows.length) return;
  row.hidden = false;
  const n = rows.filter(unidentified).length;
  $('#st-ident').textContent = n ? `${plural(n, 'game')} not identified yet.` : 'Every game is identified.';
}

async function loadArtSyncStatus() {
  const [a, y] = await Promise.all([$('#st-art') ? apiSoft('/api/artwork/status') : null, $('#st-sync') ? apiSoft('/api/sync/status') : null]);
  const el = $('#st-art');
  if (el) {
    el.textContent = !a ? 'Status unavailable.' : joinS(a.running ? 'Fetching now…' : null,
      a.counts ? `${nf.format(a.counts.icon || 0)} icons · ${nf.format(a.counts.cover || 0)} covers · ${nf.format(a.counts.banner || 0)} banners` : null,
      a.missing != null ? `${nf.format(a.missing)} missing` : null,
      a.low_res ? `${nf.format(a.low_res)} low-res` : null,
      a.last ? `last run ${a.last.at_label}: ${a.last.downloaded} downloaded, ${a.last.local} local, ${a.last.failed} failed` : 'not run yet',
      a.remote === false ? 'downloads off' : null);
    const sg = $('#st-sgdb');
    if (sg) sg.innerHTML = a?.sgdb === true ? '<span class="badge ok">Key set</span>' : a?.sgdb === false ? '<span class="badge">Key not set</span>' : '';
  }
  const ys = $('#st-sync');
  if (ys) {
    const badge = $('#st-sync-badge');
    if (!y) { ys.textContent = 'Status unavailable.'; return; }
    const parts = y.mode === 'push' ? [y.last_push_label ? `last push ${y.last_push_label}${y.last_push_ok === false ? ' (failed)' : ''}` : 'not pushed yet', y.last_error ? `error: ${y.last_error}` : null]
      : y.mode === 'receive' ? [y.agent_seen_label ? `desktop seen ${y.agent_seen_label}` : 'no desktop has pushed yet'] : ['Sync is off'];
    ys.textContent = joinS(...parts, y.token_set ? null : (y.mode !== 'off' ? 'token not set' : null));
    const ok = y.mode === 'off' ? null : y.mode === 'push' ? y.last_push_ok !== false && !y.last_error : !y.stale && !!y.agent_seen_label;
    badge.innerHTML = ok == null ? '' : `<span class="badge ${ok ? 'ok' : 'warn'}">${ok ? 'OK' : (y.stale ? 'stale' : 'check')}</span>`;
  }
}

async function loadSettingsStatus() {
  let st;
  try { st = await api('/api/settings/status'); } catch (e) { $('#st-daemon') && ($('#st-daemon').textContent = e.message); return; }
  if (!$('#st-daemon')) return;
  const badge = (ok, txt) => `<span class="badge ${ok ? 'ok' : 'warn'}">${esc(txt)}</span>`;
  const d = st.daemon;
  $('#st-daemon').textContent = d.running
    ? `pid ${d.pid} · v${d.version} · polling every ${d.poll_interval_ms ? (d.poll_interval_ms < 1000 ? `${d.poll_interval_ms} ms` : `${d.poll_interval_ms / 1000} s`) : '—'}${d.gpu_name ? ` · ${d.gpu_name}` : ''}`
    : 'Not running. Start it with `systemctl --user start pb-track` or `pb-track daemon`.';
  $('#st-daemon-badge').innerHTML = badge(d.running, d.running ? 'Running' : 'Stopped');
  const sd = st.systemd;
  $('#st-systemd').textContent = sd.available
    ? `${sd.LoadState === 'loaded' ? `${sd.ActiveState} (${sd.SubState}) · ${sd.UnitFileState || 'static'}` : 'pb-track.service is not installed. Run ./install.sh to add it.'}${sd.NRestarts && sd.NRestarts !== '0' ? ` · ${sd.NRestarts} restarts` : ''}`
    : `Unavailable: ${sd.error || 'no systemd user session'}`;
  $('#st-systemd-badge').innerHTML = sd.available ? badge(sd.ActiveState === 'active', sd.ActiveState || 'unknown') : '';
  const mc = st.mangohud;
  $('#st-mconf').textContent = !mc.exists ? `${mc.path} does not exist. “Apply” creates it.`
    : mc.configured ? `${mc.path} logs to the right folder (log_interval ${mc.log_interval}${mc.invisible ? ', alpha=0' : ''}).`
    : `${mc.path} needs: ${mc.wanted.join(', ')}`;
  $('#st-mconf-badge').innerHTML = badge(mc.configured, mc.configured ? 'Configured' : 'Needs setup');
  const sg = st.storage;
  $('#st-storage').textContent = `${sg.csv_files} CSV files (${fmtBytes(sg.csv_bytes)}) on disk · ${sg.ingested} ingested · ${sg.unmatched} unmatched · ${sg.deleted} cleaned up`;
}

afterRender.settings = () => {
  loadSettingsStatus();
  applyTheme(); // fills the Theme section
  const saveQ = [];
  let saving = false;
  const save = async (patch) => {
    saveQ.push(patch);
    if (saving) return;
    saving = true;
    while (saveQ.length) {
      // Coalesce queued edits into one PATCH.
      const merged = {};
      for (const pt of saveQ.splice(0)) for (const [sec, kv] of Object.entries(pt)) merged[sec] = { ...(merged[sec] || {}), ...kv };
      setSaveState('saving', 'Saving…');
      try {
        const r = await api('/api/settings', { method: 'PATCH', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(merged) });
        settingsCache = r.settings;
        if (!r.changed.length) { setSaveState('ok', 'All changes saved'); continue; }
        savedMtime = r.settings.config_mtime;
        if (live.running) setSaveState('wait', 'Saved · waiting for the daemon…');
        else { setSaveState('ok', 'Saved (daemon not running)'); savedMtime = null; }
        if (merged.metrics) metricsSig = '';
        if (merged.general) applyTitle(r.settings.general.effective_title);
        if (merged.ui) {
          // Layout and limits change at once, without waiting for the next live poll.
          const before = { ...(live.ui || {}) };
          live.ui = { ...(live.ui || {}), ...r.settings.ui };
          uiSig = JSON.stringify(live.ui);
          applyMode();
          if (before.poweruser !== live.ui.poweruser) { swrCache.clear(); render({ soft: true }); }
        }
      } catch (e) {
        setSaveState('err', e.message);
        toast(e.message, true);
        // Put the controls back to what is stored.
        restore();
      }
    }
    saving = false;
  };
  const get = (path) => path.split('.').reduce((o, k) => o?.[k], settingsCache);
  const restore = () => $$('[data-set]').forEach((el) => {
    const v = get(el.dataset.set.replace(/^general\.title$/, 'general.title'));
    if (el.type === 'checkbox') el.checked = !!v; else el.value = v ?? '';
  });
  $$('[data-set]').forEach((el) => {
    const [sec, key] = el.dataset.set.split('.');
    if (el.type === 'checkbox') {
      el.addEventListener('change', () => save({ [sec]: { [key]: el.checked } }));
    } else {
      const commit = () => {
        const raw = el.value.trim();
        const v = el.dataset.num != null ? (raw === '' ? null : Number(raw)) : raw;
        if (String(v ?? '') === String(get(el.dataset.set) ?? '')) return;
        if (el.dataset.num != null && v == null) { el.value = get(el.dataset.set) ?? ''; return; }
        save({ [sec]: { [key]: v } });
      };
      el.addEventListener('change', commit);
      el.addEventListener('keydown', (e) => { if (e.key === 'Enter') el.blur(); if (e.key === 'Escape') { el.value = get(el.dataset.set) ?? ''; el.blur(); } });
    }
  });
  $('#set-poll').addEventListener('click', (e) => {
    const b = e.target.closest('[data-poll]');
    if (!b || b.classList.contains('on')) return;
    $$('#set-poll button').forEach((x) => x.classList.toggle('on', x === b));
    save({ polling: { poll_interval_ms: Number(b.dataset.poll) } });
  });
  $('#set-reset').addEventListener('click', async () => {
    if (!confirm('Reset all settings to their defaults? config.toml is backed up first; aliases, ignores, timezone and theme are kept.')) return;
    try { const r = await post('/api/settings/reset', {}); toast(`Defaults restored · backup at ${r.backup}`); metricsSig = ''; savedMtime = r.settings.config_mtime; render(); } catch (e) { toast(e.message, true); }
  });
  const busy = async (btn, fn) => { btn.disabled = true; try { await fn(); } catch (e) { toast(e.message, true); } finally { btn.disabled = false; } };
  $('#set-mapply').addEventListener('click', (e) => busy(e.currentTarget, async () => {
    const r = await post('/api/settings/mangohud/apply', {});
    toast(r.backup ? `MangoHud.conf updated · old file saved as ${r.backup.split('/').pop()}` : 'MangoHud.conf written');
    loadSettingsStatus();
  }));
  $('#set-ingest').addEventListener('click', (e) => busy(e.currentTarget, async () => {
    const r = await post('/api/settings/mangohud/ingest', {});
    const rp = r.report;
    toast(`${rp.ingested} ingested · ${rp.waiting} still being written · ${rp.unmatched} unmatched${rp.deleted ? ` · ${rp.deleted} cleaned up` : ''}`);
    loadSettingsStatus();
  }));
  $('#set-stores').addEventListener('click', (e) => busy(e.currentTarget, async () => {
    const r = await post('/api/settings/stores/import', {});
    gamesCache = null;
    toast(r.games ? `Imported ${hrs(r.seconds)} across ${r.games} game${r.games === 1 ? '' : 's'}` : 'Nothing new to import');
  }));
  loadArtSyncStatus();
  $('#set-sync-mode')?.addEventListener('click', (e) => {
    const b = e.target.closest('[data-sync]');
    if (!b || b.disabled || b.classList.contains('on')) return;
    $$('#set-sync-mode button').forEach((x) => { x.classList.toggle('on', x === b); x.setAttribute('aria-pressed', String(x === b)); });
    save({ sync: { mode: b.dataset.sync } }).then(() => setTimeout(loadArtSyncStatus, 800));
  });
  const saveToken = async (v) => {
    setSaveState('saving', 'Saving…');
    try {
      const r = await api('/api/settings', { method: 'PATCH', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ sync: { token: v } }) });
      settingsCache = r.settings;
      setSaveState('ok', v ? 'Token saved' : 'Token cleared');
      render({ soft: true });
    } catch (e) { setSaveState('err', e.message); toast(e.message, true); }
  };
  $('#set-token-save')?.addEventListener('click', () => { const v = $('#set-token').value; if (!v.trim()) { $('#set-token').focus(); return; } saveToken(v.trim()); });
  $('#set-token')?.addEventListener('keydown', (e) => { if (e.key === 'Enter') $('#set-token-save').click(); });
  $('#set-token-clear')?.addEventListener('click', async () => { if (await modal({ title: 'Clear the sync token?', body: '<p class="faint">Pushes stop working until a token is set on both sides again.</p>', ok: 'Clear', danger: true })) saveToken(''); });
  $('#art-missing')?.addEventListener('click', (e) => busy(e.currentTarget, async () => {
    const r = await post('/api/artwork/refresh', { ids: null, force: false });
    toast(r.started === false ? 'A refresh is already running' : 'Fetching missing artwork in the background…');
    setTimeout(loadArtSyncStatus, 3000);
  }));
  loadIdentStatus();
  $('#ident-run')?.addEventListener('click', (e) => busy(e.currentTarget, async () => {
    if (await runIdentify(null)) setTimeout(loadIdentStatus, 8000);
  }));
  $('#art-hq')?.addEventListener('click', async (e) => {
    const b = e.currentTarget;
    const m = await apiSoft('/api/manage');
    const rows = m ? [...(m.apps || []), ...(m.roblox || [])] : [];
    if (!rows.some((r) => 'art_low' in r)) { toast('This needs a newer pb-track server.', true); return; }
    const ids = rows.filter((r) => r.art_low && !r.ignored).map((r) => r.id);
    if (!ids.length) { toast('No low-res art found'); return; }
    if (!(await confirmHQ(ids, null))) return;
    busy(b, async () => { await runHQ(ids); setTimeout(loadArtSyncStatus, 3000); });
  });
  $('#art-all')?.addEventListener('click', async (e) => {
    const b = e.currentTarget;
    if (!(await modal({ title: 'Re-pull all artwork?', body: '<p class="faint">Every automatic icon, cover and banner is looked up again in the background. Custom images are kept.</p>', ok: 'Re-pull all' }))) return;
    busy(b, async () => { const r = await post('/api/artwork/refresh', { ids: null, force: true }); toast(r.started === false ? 'A refresh is already running' : 'Re-pulling all artwork in the background…'); setTimeout(loadArtSyncStatus, 3000); });
  });
  // Read-only mirror: settings live on the desktop.
  if (RO()) {
    $$('#main .settings input, #main .settings select, #main .settings button:not([data-theme]):not([data-copy]):not([data-copy-el]), #set-reset').forEach((el) => { el.disabled = true; });
    $('#main .settings')?.insertAdjacentHTML('afterbegin', '<div class="card pad ro-note">This server is a read-only mirror of your desktop. Change settings there; they arrive with the next push.</div>');
  }
};

// ---------- game graph, Overview, platform tabs ----------
let gameData = null;

/** Full-width graph of one session on a game page (latest with telemetry first). */
function gameGraphHTML(g) {
  const list = (g.session_list || []).slice(0, 400);
  if (!list.length || !M('session_chart')) return '';
  const withPerf = list.filter((s) => s.perf || s.open);
  const first = (withPerf[0] || list[0]).id;
  const opts = list.map((s) => `<option value="${esc(s.id)}" ${s.id === first ? 'selected' : ''}>${esc(joinS(`${s.when_label || s.date_label} – ${s.end_clock || ''}`, dur(s.duration_secs), s.perf?.avg_fps != null ? `${fmtFps(s.perf.avg_fps)} FPS` : (s.open ? 'live' : 'no telemetry')))}</option>`).join('');
  return `<div class="section"><div class="section-head"><h2>Performance graph</h2>
      <select class="field" id="game-graph-pick" title="Session">${opts}</select></div>
    <div class="card gx-graph"><div class="sperf flat" id="game-graph" data-sid="${esc(first)}"></div></div></div>`;
}

// Overview: live card, KPIs, Top Games, Recent Games, habits.
let ovData = null;

function srcOptions(sel, plats) {
  const ids = ['', ...(plats || []).filter((p) => p.has_data).map((p) => p.id)];
  return ids.map((id) => `<option value="${esc(id)}" ${id === sel ? 'selected' : ''}>${id ? esc(LNAME[id] || (plats.find((p) => p.id === id) || {}).label || id) : 'All sources'}</option>`).join('');
}

function topGamesInner() {
  const { games } = ovData;
  const src = prefs.get('topSrc', '');
  const n = Number(UI('top_games', 8)) || 8;
  const list = games.filter((g) => g.kind !== 'rollup' && !g.ignored && !g.hidden && g.total_secs > 0 && (!src || platformOf(g) === src))
    .sort((a, b) => b.total_secs - a.total_secs).slice(0, n);
  if (!list.length) return '<div class="empty"><b>Nothing here yet</b>Games from this source show up once played.</div>';
  const top = list[0].total_secs || 1;
  return `<div class="xlist">${list.map((g, i) => `<a class="xrow" href="${gameHref(g.id)}">
      <span class="rk">${i + 1}</span>${img(g.icon, 'icon-img', '', mono(g.name))}
      <span class="nm"><b>${esc(g.name)}</b><span class="sub">${pill(g.launcher)}${g.baseline_secs && g.tracked_secs ? `<span class="faint">${hrs(g.tracked_secs)} tracked</span>` : (g.baseline_secs && !g.tracked_secs ? '<span class="faint">baseline</span>' : '')}</span></span>
      <span class="bar" style="--pc:${pcolor(platformOf(g))}"><i style="width:${Math.max(2, (g.total_secs / top) * 100)}%"></i></span>
      <span class="hv">${hrs(g.total_secs)}</span>${icon('chev-r')}</a>`).join('')}</div>`;
}

function recentGamesInner() {
  const { recent, byId } = ovData;
  const src = prefs.get('recSrc', '');
  const n = Number(UI('top_games', 8)) || 8;
  const seen = new Set();
  const list = [];
  for (const s of recent) {
    if (seen.has(s.game_id)) continue;
    if (src && platformOf(byId.get(s.game_id) || { id: s.game_id, launcher: s.launcher, name: s.game }) !== src) continue;
    seen.add(s.game_id);
    list.push(s);
    if (list.length >= n) break;
  }
  if (!list.length) return '<div class="empty"><b>No recent sessions</b>Sessions from this source show up here.</div>';
  return `<div class="xlist">${list.map((s) => `<a class="xrow rec" href="${gameHref(s.game_id)}">
      ${img(s.icon, 'icon-img', '', mono(s.game))}
      <span class="nm"><b>${esc(s.game)}</b><span class="sub faint">${s.open ? '<span class="live-badge">Live</span> ' : ''}${esc(`${s.when_label} – ${s.open ? 'now' : s.end_clock}`)} · ${esc(dur(s.duration_secs))}${s.perf?.avg_fps != null && M('avg_fps') ? ` · ${fmtFps(s.perf.avg_fps)} FPS` : ''}</span></span>
      ${pill(byId.get(s.game_id)?.launcher || s.launcher)}${icon('chev-r')}</a>`).join('')}</div>`;
}

async function viewOverviewX() {
  const lf = prefs.get('insLauncher', '');
  const [s, ins, gl, rec, plats] = await Promise.all([
    swr('/api/summary'), swr('/api/insights' + (lf ? `?launcher=${lf}` : '')),
    swr('/api/games?rollup=0&baseline=1&hidden=0'), swr('/api/sessions?limit=300'), loadPlatforms(),
  ]);
  insightsCache = ins;
  const byId = new Map(gl.games.map((g) => [g.id, g]));
  ovData = { games: gl.games, recent: rec.sessions, byId, plats };
  const tracked = s.tracked_secs, base = s.baseline_secs, total = s.total_secs || 1;
  const lg = s.longest ? byId.get(s.longest.game_id) : null;
  const kpi = (ic, k, v, sub, extra = '', tipText = '') => `<div class="kpi"${tipText ? ` data-tip="${esc(tipText)}"` : ''}><div class="k">${k}</div><div class="v">${v}</div>${extra}<div class="s">${sub}</div></div>`;
  const kpis = `<div class="kpis xkpis six">
    ${kpi('clock', 'Total playtime', hrsSplit(s.total_secs), `${hrs(tracked)} tracked · ${hrs(base)} baseline`,
      `<div class="split"><i style="width:${(tracked / total) * 100}%;background:var(--accent)"></i><i style="width:${(base / total) * 100}%;background:var(--raised-2)"></i></div>`,
      `<b>${hrs(tracked)}</b> tracked · <b>${hrs(base)}</b> historical baseline (time from before tracking began)`)}
    ${kpi('layers', 'Tracked', hrsSplit(tracked), `${hrs(s.live_secs)} live${s.backfill_secs > 0 ? ` · ${hrs(s.backfill_secs)} from Sober logs` : ''}`, '', s.backfill_secs > 0 ? 'Timestamped sessions: recorded live, or rebuilt from Sober logs. The baseline is not included.' : 'Timestamped sessions recorded live. The baseline is not included.')}
    ${kpi('list', 'Sessions played', nf.format(s.sessions), `avg ${dur(s.avg_secs)} per session`)}
    ${kpi('trophy', 'Longest session', s.longest ? esc(dur(s.longest.secs)) : '—', s.longest ? `${esc(s.longest.game)}${lg ? ` · ${esc(LNAME[platformOf(lg)] || lg.launcher_label || '')}` : ''}` : 'no sessions yet', '', s.longest ? s.longest.date : '')}
    ${kpi('flame', 'Daily streak', `${s.streak_current}<small> day${s.streak_current === 1 ? '' : 's'}</small>`, `longest ${s.streak_longest} day${s.streak_longest === 1 ? '' : 's'}`)}
    ${kpi('clock', 'Today', hrsSplit(s.today_secs), `${hrs(s.week_secs)} this week`)}
  </div>`;
  const launcherOpts = ['', ...LORDER].map((l) => `<option value="${l}" ${l === lf ? 'selected' : ''}>${l ? LNAME[l] : 'All sources'}</option>`).join('');
  const peak = ins.peak_hour;
  return `
    <div class="page-head"><div><h1>Overview</h1><div class="sub">Times in ${esc(s.timezone)}</div></div></div>
    ${heroHTML()}
    ${kpis}
    <div class="grid-2 even section">
      <div class="card xcard-box"><div class="ch-head"><div><h3>Top games</h3></div>
        <select class="field sm" id="top-src" aria-label="Source">${srcOptions(prefs.get('topSrc', ''), plats)}</select></div><div id="top-body">${topGamesInner()}</div></div>
      <div class="card xcard-box"><div class="ch-head"><div><h3>Recent games</h3></div>
        <select class="field sm" id="rec-src" aria-label="Source">${srcOptions(prefs.get('recSrc', ''), plats)}</select></div><div id="rec-body">${recentGamesInner()}</div></div>
    </div>
    <div class="section"><div class="section-head"><h2>Habits</h2>
      <div style="display:flex;gap:10px;align-items:center"><select class="field" id="ins-launcher">${launcherOpts}</select></div></div>
      <div class="grid-2">
        <div class="card chart-card"><div class="ch-head"><div><h3>Time of day</h3><div class="ch-sub">${peak != null ? `Peak hour ${pad2(peak)}:00–${pad2((peak + 1) % 24)}:00${ins.archetype ? ` · ${esc(String(ins.archetype).toLowerCase())}` : ''}` : 'No tracked sessions yet'}</div></div></div>${hoursChart(ins.hours, peak)}</div>
        <div class="card chart-card"><div class="ch-head"><div><h3>Day of week</h3></div></div>${dowChart(ins.dow)}</div>
      </div>
      <div class="card chart-card" style="margin-top:12px" id="stack-card">${stackCardInner(ins)}</div>
      <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Activity</h3></div></div>${heatmap(ins.heatmap)}</div>
    </div>`;
}

const afterOverviewClassic = afterRender[''];
afterRender[''] = (arg) => {
  afterOverviewClassic?.(arg);
  $('#top-src')?.addEventListener('change', (e) => { prefs.set('topSrc', e.target.value); $('#top-body').innerHTML = topGamesInner(); });
  $('#rec-src')?.addEventListener('change', (e) => { prefs.set('recSrc', e.target.value); $('#rec-body').innerHTML = recentGamesInner(); });
};

// Platform tabs (#/platform/<id>): Minecraft, Roblox, Steam, Epic, …
let platData = null;
const KIND_LABEL = { server: 'Server', world: 'Singleplayer', realm: 'Realm' };
const KIND_ICON = { server: 'globe', world: 'map', realm: 'cloud' };
const CONTENT_LABEL = { mod: 'Mod', resourcepack: 'Resource pack', shader: 'Shader' };
const CONTENT_ICON = { mod: 'puzzle', resourcepack: 'image', shader: 'sun' };

function platKpi(k, v, s, extra = '') {
  return `<div class="kpi"><div class="k">${k}</div><div class="v">${v}</div>${extra}<div class="s">${s}</div></div>`;
}

function fpsKpi(p, note) {
  const v = p.avg_fps != null ? `${fmtFps(p.avg_fps)}<small> / ${fmtFps(p.p1_low_fps)}</small>` : '—';
  return platKpi('Avg FPS / 1% low', v, p.avg_fps != null ? `Across ${p.fps_sessions} session${p.fps_sessions === 1 ? '' : 's'}${note ? ` · ${note}` : ''}` : 'No FPS data yet');
}

function launcherChips(p) {
  if (!p.launchers.length) return '<div class="s">no sessions yet</div>';
  return `<div class="lchips">${p.launchers.map((l) => `<div class="lchip">${pill(l.launcher)}<span>${hrs(l.secs)} <span class="faint">(${pct0(l.share * 100)})</span></span></div>`).join('')}</div>`;
}

function placeRows() {
  const p = platData;
  const f = prefs.get('placeType', '');
  const rows = (p.places || []).filter((x) => !f || x.kind === f);
  if (!rows.length) return `<div class="empty"><b>${p.places?.length ? 'Nothing of this type' : 'No servers or worlds yet'}</b>Servers come from logs/latest.log; worlds from “Preparing level”; Realms from the Realms connect task.</div>`;
  const sub = (x) => {
    if (x.kind === 'server') {
      // The MOTD; else the address (when it differs from the name); never a generic label.
      if (x.motd) return `<span class="motd" title="${esc(x.motd)}">${esc(x.motd)}</span>`;
      if (x.address && x.address !== x.label) return `<span class="faint mono">${esc(x.address)}</span>`;
      return x.version ? `<span class="faint">${esc(x.version)}</span>` : '';
    }
    return `<span class="faint">${x.kind === 'world' ? 'Singleplayer world' : 'Minecraft Realms'}</span>`;
  };
  return `<div class="tbl-wrap"><table class="tbl xtbl"><thead><tr><th>Name / address</th><th>Type</th><th>Launcher</th><th class="r">Time played</th><th class="r">Sessions</th><th>Last visited</th>${PU() ? '<th class="r">Avg FPS</th>' : ''}<th></th></tr></thead><tbody>
    ${rows.map((x) => `<tr class="link-row" data-href="#/game/native%3Aminecraft">
      <td><div class="place"><span class="kic k-${x.kind}">${icon(KIND_ICON[x.kind])}</span><div style="min-width:0"><div class="srv-name">${esc(x.label)}</div><div class="psub">${sub(x)}</div></div></div></td>
      <td class="muted">${KIND_LABEL[x.kind]}</td><td>${x.launcher ? pill(x.launcher) : '<span class="faint">—</span>'}</td>
      <td class="r"><b>${esc(hrs(x.total_secs))}</b></td><td class="r">${nf.format(x.sessions)}</td><td class="muted">${esc(x.last_visited_label)}</td>
      ${PU() ? `<td class="r">${fmtFps(x.avg_fps)}</td>` : ''}<td class="r faint">${icon('chev-r')}</td></tr>`).join('')}
  </tbody></table></div>`;
}

function contentRows() {
  const p = platData;
  const f = prefs.get('contentType', '');
  let rows = p.content.filter((x) => !f || x.kind === f);
  const limit = PU() || platData._all ? rows.length : 25;
  const more = rows.length > limit ? rows.length - limit : 0;
  rows = rows.slice(0, limit);
  if (!rows.length) return '<div class="empty"><b>Nothing of this type</b></div>';
  return `<div class="tbl-wrap"><table class="tbl xtbl"><thead><tr><th>Name</th><th>Type</th><th class="r" data-tip="Sessions it was loaded in / sessions with content recorded">Usage</th><th class="r">Time played</th></tr></thead><tbody>
    ${rows.map((x) => `<tr><td><div class="place"><span class="kic">${icon(CONTENT_ICON[x.kind] || 'puzzle')}</span><b class="srv-name">${esc(x.name)}</b></div></td>
      <td class="muted">${CONTENT_LABEL[x.kind] || esc(x.kind)}</td>
      <td class="r"><span class="usage"><i style="width:${p.content_sessions ? (x.sessions / p.content_sessions) * 100 : 0}%"></i></span>${nf.format(x.sessions)} / ${nf.format(p.content_sessions)}</td>
      <td class="r">${esc(hrs(x.secs))}</td></tr>`).join('')}
  </tbody></table></div>${more ? `<div style="text-align:center;padding:10px"><button class="btn sm" id="content-all">Show ${more} more</button></div>` : ''}`;
}

function gamesTable(p) {
  const q = (prefs.get('platQ', '') || '').toLowerCase();
  const list = p.games.filter((g) => !q || g.name.toLowerCase().includes(q));
  if (!list.length) return `<div class="empty"><b>${p.games.length ? 'No matches' : 'Nothing played here yet'}</b>${p.games.length ? 'Try another filter.' : 'Games from this source show up once played.'}</div>`;
  const top = Math.max(1, ...list.map((g) => g.total_secs));
  return `<div class="tbl-wrap"><table class="tbl xtbl"><thead><tr><th class="r">#</th><th>${p.id === 'roblox' ? 'Experience' : 'Game'}</th><th class="r">Total</th><th></th><th class="r">Tracked</th><th class="r">Baseline</th><th class="r">Sessions</th>${M('avg_fps') ? '<th class="r">Avg FPS</th>' : ''}<th>Last played</th></tr></thead><tbody>
    ${list.map((g, i) => `<tr class="link-row" data-href="${gameHref(g.id)}"><td class="r faint">${i + 1}</td>
      <td><a class="gname" href="${gameHref(g.id)}">${img(g.icon, 'icon-img', '', mono(g.name))}<b>${esc(g.name)}</b></a></td>
      <td class="r"><b>${hrs(g.total_secs)}</b></td><td><div class="share" style="--pc:${pcolor(p.id)}"><i style="width:${Math.max(1, (g.total_secs / top) * 100)}%"></i></div></td>
      <td class="r">${g.tracked_secs ? hrs(g.tracked_secs) : '—'}</td><td class="r">${g.baseline_secs ? hrs(g.baseline_secs) : '—'}</td>
      <td class="r">${nf.format(g.sessions)}</td>${M('avg_fps') ? `<td class="r">${fmtFps(g.avg_fps)}</td>` : ''}
      <td class="muted">${esc(g.last_played_label || (g.baseline_secs ? 'Baseline only' : '—'))}</td></tr>`).join('')}
  </tbody></table></div>`;
}

async function viewPlatform(id) {
  id = (id || '').toLowerCase();
  const p = await swr(`/api/platform/${encodeURIComponent(id)}`);
  platData = p;
  loadPlatforms();
  const tz = esc(p.timezone);
  const recent = p.recent.length ? `<div class="section"><div class="section-head"><h2>Recent sessions</h2><a class="hint link" href="#/sessions" data-sess-src="${esc(id)}">All ${esc(p.label)} sessions ${icon('chev-r')}</a></div>${sessionGroups(p.recent)}</div>` : '';
  const head = (title, sub) => `<div class="page-head"><div class="plat-title"><span class="pico big" style="--pc:${pcolor(id)}">${icon(PICON[id] || 'p-box')}</span><div><h1>${esc(title)}</h1><div class="sub">${sub}</div></div></div></div>`;
  if (id === 'minecraft') {
    const names = p.launchers.map((l) => l.label);
    const via = names.length ? `${names.join(', ')}, and other Minecraft launchers` : 'Modrinth, Prism and the native launcher';
    const c = p.place_counts;
    const placeSub = joinS(`${c.server} server${c.server === 1 ? '' : 's'}`, `${c.world} singleplayer`, `${c.realm} realm${c.realm === 1 ? '' : 's'}`);
    const types = [['', 'All types'], ['server', 'Servers'], ['world', 'Singleplayer'], ['realm', 'Realms']];
    const ctypes = [['', 'All types'], ...['mod', 'resourcepack', 'shader'].filter((k) => p.content.some((x) => x.kind === k)).map((k) => [k, `${CONTENT_LABEL[k]}s`])];
    return `${head('Minecraft', `Unified playtime across ${esc(via)} · ${tz}`)}
      <div class="kpis xkpis">
        ${platKpi(`Total Minecraft playtime`, hrsSplit(p.total_secs), `${nf.format(p.sessions)} session${p.sessions === 1 ? '' : 's'}${p.sessions ? ` · ${dur(p.avg_secs)} avg session` : ''}`)}
        <div class="kpi wide2"><div class="k">Launchers combined</div>${launcherChips(p)}${p.instances?.length ? `<div class="s">${p.instances.length} instance${p.instances.length === 1 ? '' : 's'}: ${esc(p.instances.map((x) => x.name).slice(0, 4).join(', '))}${p.instances.length > 4 ? '…' : ''}</div>` : ''}</div>
        ${platKpi(`Servers and worlds visited`, nf.format(p.places.length), placeSub)}
        ${M('avg_fps') ? fpsKpi(p, esc(p.edition)) : ''}
      </div>
      <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Servers, worlds and realms</h3><div class="ch-sub">Server descriptions are the server’s own MOTD${p.places.some((x) => x.kind === 'server' && !x.motd) ? ' (looked up while you play, when “Look up server names” is on)' : ''}</div></div>
        <select class="field sm" id="place-type">${types.map(([v, l]) => `<option value="${v}" ${v === prefs.get('placeType', '') ? 'selected' : ''}>${l}</option>`).join('')}</select></div>
        <div id="place-body">${placeRows()}</div></div></div>
      ${p.content.length ? `<div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Mods and resource packs</h3><div class="ch-sub">Read from the instance folder while Minecraft runs · ${nf.format(p.content_sessions)} session${p.content_sessions === 1 ? '' : 's'} recorded</div></div>
        <select class="field sm" id="content-type">${ctypes.map(([v, l]) => `<option value="${v}" ${v === prefs.get('contentType', '') ? 'selected' : ''}>${l}</option>`).join('')}</select></div>
        <div id="content-body">${contentRows()}</div></div></div>` : ''}
      ${recent}`;
  }
  if (id === 'roblox') {
    const exp = p.games.length;
    return `${head('Roblox', `Every experience with its own time · live, Sober logs and historical baseline · ${tz}`)}
      <div class="kpis xkpis">
        ${platKpi(`Total Roblox playtime`, hrsSplit(p.total_secs), `${hrs(p.tracked_secs)} tracked · ${hrs(p.baseline_secs)} baseline`)}
        ${platKpi(`Experiences`, nf.format(exp), p.games[0] ? `most played: ${esc(p.games[0].name)}` : 'none yet')}
        ${platKpi(`Sessions`, nf.format(p.sessions), p.sessions ? `${dur(p.avg_secs)} avg · longest ${dur(p.longest_secs)}` : 'no timestamped sessions')}
        ${M('avg_fps') ? fpsKpi(p, 'capped FPS') : ''}
      </div>
      <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Experiences</h3><div class="ch-sub">Time per experience; several places of one game count together</div></div>
        <input class="field sm" id="plat-q" placeholder="Filter experiences…" value="${esc(prefs.get('platQ', ''))}"></div>
        <div id="plat-games">${gamesTable(p)}</div></div></div>
      ${recent}`;
  }
  return `${head(p.label, `${nf.format(p.games.length)} game${p.games.length === 1 ? '' : 's'} · ${tz}`)}
    <div class="kpis xkpis">
      ${platKpi(`Total ${esc(p.label)} playtime`, hrsSplit(p.total_secs), p.baseline_secs ? `${hrs(p.tracked_secs)} tracked · ${hrs(p.baseline_secs)} baseline` : `${nf.format(p.sessions)} sessions`)}
      ${platKpi(`Games`, nf.format(p.games.length), p.games[0] ? `most played: ${esc(p.games[0].name)}` : (id === 'steam' ? 'Steam tracking may be off in Settings → Tracking sources' : 'nothing played here yet'))}
      ${platKpi(`Sessions`, nf.format(p.sessions), p.sessions ? `${dur(p.avg_secs)} avg · last ${esc(p.last_played_label || '')}` : 'no sessions yet')}
      ${M('avg_fps') ? fpsKpi(p, '') : ''}
    </div>
    <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Games</h3></div>
      <input class="field sm" id="plat-q" placeholder="Filter games…" value="${esc(prefs.get('platQ', ''))}"></div>
      <div id="plat-games">${gamesTable(p)}</div></div></div>
    ${recent}`;
}

afterRender.platform = () => {
  $('#place-type')?.addEventListener('change', (e) => { prefs.set('placeType', e.target.value); $('#place-body').innerHTML = placeRows(); });
  $('#content-type')?.addEventListener('change', (e) => { prefs.set('contentType', e.target.value); $('#content-body').innerHTML = contentRows(); });
  $('#content-body')?.addEventListener('click', (e) => { if (e.target.closest('#content-all')) { platData._all = true; $('#content-body').innerHTML = contentRows(); } });
  $('#plat-q')?.addEventListener('input', (e) => { prefs.set('platQ', e.target.value); $('#plat-games').innerHTML = gamesTable(platData); });
  // "All … sessions" opens the Sessions page filtered to this platform.
  $('[data-sess-src]')?.addEventListener('click', (e) => {
    const f = sessFilters();
    prefs.set('sessF', { ...f, game: '', launcher: e.currentTarget.dataset.sessSrc });
  });
};

// Session cards open with Enter / Space as well.
document.addEventListener('keydown', (e) => {
  const c = e.target.classList && e.target.classList.contains('xcard') ? e.target : null;
  if (!c || (e.key !== 'Enter' && e.key !== ' ')) return;
  e.preventDefault();
  const cb = document.body.classList.contains('sselect') && c.querySelector('[data-ssel]');
  if (cb) { cb.checked = !cb.checked; sessTick(cb, e.shiftKey); return; }
  const b = c.querySelector('[data-perf]');
  if (b) togglePerf(c, b.dataset.perf, b);
});

// ---------- statistics (#/stats) ----------
const STAT_RANGES = [['7', '7d'], ['30', '30d'], ['90', '90d'], ['365', '1y'], ['', 'All']];
let statsData = null;
const statsQuery = () => `/api/stats?launcher=${encodeURIComponent(prefs.get('statsLauncher', ''))}&days=${encodeURIComponent(prefs.get('statsDays', '30'))}`;
const shareOf = (x) => (x == null ? 0 : x > 1 ? x : x * 100);

/** Rows sorted by one key; missing values always go last. */
function sortedBy(rows, k, d) {
  return [...rows].sort((a, b) => {
    const x = a[k], y = b[k];
    if (x == null && y == null) return 0;
    if (x == null) return 1;
    if (y == null) return -1;
    return (typeof x === 'string' ? x.localeCompare(y) : x - y) * d;
  });
}

/** Sortable table: columns {k, label, fmt, bar, max, m (metric toggle), cell, left}. Sort state lives in prefs[pk]. */
function sortTable(rows, cols, pk, def) {
  const st = prefs.get(pk, def);
  const vis = cols.filter((c) => !c.m || M(c.m));
  const list = sortedBy(rows, st.k, st.d);
  const maxes = {};
  vis.forEach((c) => { if (c.bar) maxes[c.k] = c.max || Math.max(0, ...rows.map((r) => r[c.k] ?? 0)); });
  const th = (c) => `<th class="sortable ${c.left ? '' : 'r'}" data-tsort="${c.k}" data-pk="${pk}" tabindex="0" aria-sort="${st.k === c.k ? (st.d < 0 ? 'descending' : 'ascending') : 'none'}">${c.label}${st.k === c.k ? `<span class="arr">${st.d < 0 ? '↓' : '↑'}</span>` : ''}</th>`;
  const td = (c, r) => {
    if (c.cell) return c.cell(r);
    const v = r[c.k];
    const f = c.fmt ? c.fmt(v) : esc(v ?? '—');
    if (!c.bar || v == null) return `<td class="r">${f}</td>`;
    return `<td class="r"><div class="cb ${c.bar === true ? '' : c.bar}"><i style="width:${maxes[c.k] ? Math.min(100, (v / maxes[c.k]) * 100) : 0}%"></i><span>${f}</span></div></td>`;
  };
  return `<div class="tbl-wrap"><table class="tbl xtbl stbl"><thead><tr>${vis.map(th).join('')}</tr></thead><tbody>${list.map((r) => `<tr>${vis.map((c) => td(c, r)).join('')}</tr>`).join('')}</tbody></table></div>`;
}

const gameCell = (r, sub = '') => `<td><a class="gname" href="${gameHref(r.id)}">${img(r.icon || mono(r.name), 'icon-img', '', mono(r.name))}<span style="min-width:0"><b>${esc(r.name)}</b>${sub ? `<span class="gsub">${sub}</span>` : ''}</span></a></td>`;
const tC = (v) => fmtC(v) ?? '—';
const PERF_COLS = [
  { k: 'name', label: 'Game', left: true, cell: (r) => gameCell(r, joinS(r.launcher ? esc(LNAME[r.launcher] || r.launcher_label || r.launcher) : null, r.sessions_with_fps != null ? `${plural(r.sessions_with_fps, 'session')} with FPS` : null)) },
  { k: 'hours', label: 'Hours', fmt: (v) => (v == null ? '—' : hrs(v * 3600)) },
  { k: 'avg_fps', label: 'Avg FPS', m: 'avg_fps', fmt: fmtFps, bar: 'fps' },
  { k: 'median_fps', label: 'Median', m: 'median_fps', fmt: fmtFps, bar: 'fps' },
  { k: 'p1_low', label: '1% low', m: 'p1_low', fmt: fmtFps, bar: 'fps' },
  { k: 'p01_low', label: '0.1% low', m: 'p01_low', fmt: fmtFps, bar: 'fps' },
  { k: 'frametime_p99_ms', label: 'Frame time p99', m: 'frametime', fmt: fmtMs, bar: 'ft' },
  { k: 'avg_cpu_pct', label: 'CPU', m: 'cpu_pct', fmt: fmtPct, bar: 'cpu', max: 100 },
  { k: 'avg_gpu_pct', label: 'GPU', m: 'gpu_pct', fmt: fmtPct, bar: 'gpu', max: 100 },
  { k: 'avg_cpu_temp', label: 'CPU °C avg', m: 'cpu_temp', fmt: tC, bar: 'temp', max: 100 },
  { k: 'peak_cpu_temp', label: 'CPU °C peak', m: 'cpu_temp', fmt: tC, bar: 'temp', max: 100 },
  { k: 'avg_gpu_temp', label: 'GPU °C avg', m: 'gpu_temp', fmt: tC, bar: 'temp', max: 100 },
  { k: 'peak_gpu_temp', label: 'GPU °C peak', m: 'gpu_temp', fmt: tC, bar: 'temp', max: 100 },
];
const CAD_COLS = [
  { k: 'name', label: 'Game', left: true, cell: (r) => gameCell(r) },
  { k: 'sessions', label: 'Sessions', fmt: (v) => nf.format(v || 0), bar: true },
  { k: 'active_days', label: 'Active days', fmt: (v) => (v == null ? '—' : nf.format(v)), bar: true },
  { k: 'median_gap_days', label: 'Median gap', fmt: (v) => (v == null ? '—' : `${fmt1(v)} d`) },
  { k: 'last_label', label: 'Last played', left: true, cell: (r) => `<td class="muted">${esc(r.last_label || '—')}</td>` },
];
const STAT_TABLES = {
  statsPerf: () => sortTable(statsData.perf || [], PERF_COLS, 'statsPerf', { k: 'hours', d: -1 }),
  statsCad: () => sortTable(statsData.cadence || [], CAD_COLS, 'statsCad', { k: 'sessions', d: -1 }),
};

function tagBars(s) {
  const list = s.tags || [];
  if (!list.length && !s.untagged_secs) return '<div class="empty"><b>No tags yet</b>Genres come from Steam and Roblox (Settings → Artwork); add your own on a game page or in Manage.</div>';
  const max = Math.max(1, ...list.map((t) => t.secs || 0), s.untagged_secs || 0);
  const total = s.total_secs || 1;
  // The row shows share and games; the session count is in the tooltip so nothing gets cut off.
  const row = (label, secs, sub, more = '', cls = '') => `<div class="hb ${cls}" data-tip="<b>${tipEsc(label)}</b><br>${esc(joinS(dur(secs), sub, more))}"><span class="l">${esc(label)}</span><span class="t"><i style="width:${(secs / max) * 100}%"></i></span><span class="v">${hrs(secs)}</span><span class="x">${esc(sub)}</span></div>`;
  return `<div class="hbars">${list.map((t) => row(t.tag, t.secs || 0, joinS(pct0(shareOf(t.share)), plural(t.games, 'game')), t.sessions != null ? plural(t.sessions, 'session') : '')).join('')}
    ${s.untagged_secs ? `<div class="hb-sep"></div>${row('Untagged', s.untagged_secs, pct0((s.untagged_secs / total) * 100), '', 'un')}` : ''}</div>
    <div class="faint hb-note">Games with several tags count toward each one.</div>`;
}

/** Avg FPS (x) against 1% low (y), one dot per game; the diagonal is “1% low = average”. */
function fpsScatter(list) {
  const pts = list.filter((p) => p.avg_fps != null && p.p1_low != null);
  if (!pts.length || !M('avg_fps') || !M('p1_low')) return `<div class="empty"><b>No FPS data in this range</b>${M('avg_fps') ? 'Games with MangoHud or Sober FPS show up here.' : 'FPS metrics are hidden in Settings.'}</div>`;
  const W = 440, H = 250, L = 36, R = 12, T = 14, B = 32;
  // Four even steps of a round size, so the tick labels are whole, readable numbers (0, 40, 80…).
  const top = Math.max(...pts.map((p) => p.avg_fps)) * 1.05;
  const step = niceMax(top / 4);
  const mx = step * Math.max(1, Math.ceil(top / step));
  const X = (v) => L + (v / mx) * (W - L - R), Y = (v) => H - B - (v / mx) * (H - T - B);
  const ticks = Array.from({ length: Math.round(mx / step) + 1 }, (_, i) => i * step);
  const grid = ticks.map((v) => `<line class="gl" x1="${L}" x2="${W - R}" y1="${Y(v)}" y2="${Y(v)}"/><text x="${L - 6}" y="${Y(v) + 3}" text-anchor="end">${Math.round(v)}</text><text x="${X(v)}" y="${H - B + 14}" text-anchor="middle">${Math.round(v)}</text>`).join('');
  const maxH = Math.max(1, ...pts.map((p) => p.hours || 0));
  const dots = sortedBy(pts, 'hours', -1).map((p) => `<circle cx="${X(p.avg_fps).toFixed(1)}" cy="${Y(Math.min(p.p1_low, mx)).toFixed(1)}" r="${(4 + Math.sqrt((p.hours || 0) / maxH) * 7).toFixed(1)}" style="fill:${lc(p.launcher)}" data-tip="<b>${tipEsc(p.name)}</b><br>${fmtFps(p.avg_fps)} avg · ${fmtFps(p.p1_low)} 1% low${p.hours != null ? ` · ${esc(hrs(p.hours * 3600))}` : ''}"/>`).join('');
  return `<svg class="scat" viewBox="0 0 ${W} ${H}" role="img" aria-label="Average FPS against 1% low FPS per game">${grid}
    <line class="diag" x1="${X(0)}" y1="${Y(0)}" x2="${X(mx)}" y2="${Y(mx)}"/>
    <text class="at" x="${W - R}" y="${H - 4}" text-anchor="end">avg FPS →</text><text class="at" x="${L}" y="${T - 2}" text-anchor="start">↑ 1% low</text>${dots}</svg>`;
}

/** Plain vertical bars with a tooltip per bar. */
function vbars(items, val, tipFn, labelFn) {
  if (!items.length || !items.some((x) => val(x) > 0)) return '<div class="empty"><b>Nothing in this range</b></div>';
  const max = Math.max(1, ...items.map(val));
  const peak = items.reduce((bi, x, i) => (val(x) > val(items[bi]) ? i : bi), 0);
  return `<div class="bars">${items.map((x, i) => `<div class="b ${val(x) === 0 ? 'zero' : i === peak ? 'peak' : ''}" data-tip="${tipFn(x)}"><i style="height:${Math.max(1.5, (val(x) / max) * 100)}%"></i></div>`).join('')}</div>
    <div class="axis">${items.map((x, i) => `<span>${labelFn(x, i)}</span>`).join('')}</div>`;
}

/** Weekday × hour of day, seconds per cell, in the stats timezone. */
function whHeat(rows) {
  if (!Array.isArray(rows) || rows.length !== 7) return '<div class="empty"><b>No data</b></div>';
  const vals = rows.flat().filter((v) => v > 0).sort((a, b) => a - b);
  if (!vals.length) return '<div class="empty"><b>Nothing in this range</b></div>';
  const q = (p) => vals[Math.min(vals.length - 1, Math.floor(p * vals.length))];
  const t1 = q(0.25), t2 = q(0.5), t3 = q(0.8);
  const level = (s) => (s <= 0 ? 0 : s <= t1 ? 1 : s <= t2 ? 2 : s <= t3 ? 3 : 4);
  const head = `<span></span>${Array.from({ length: 24 }, (_, h) => `<span class="hh">${h % 3 === 0 ? pad2(h) : ''}</span>`).join('')}`;
  const body = rows.map((r, d) => `<span class="l">${DOW[d]}</span>${r.map((v, h) => `<i data-l="${level(v)}" data-tip="<b>${DOW[d]} ${pad2(h)}:00–${pad2((h + 1) % 24)}:00</b><br>${v > 0 ? esc(dur(v)) : 'No play'}"></i>`).join('')}`).join('');
  return `<div class="wh">${head}${body}</div>
    <div class="heat-legend">Less <i style="background:var(--heat-0)"></i><i style="background:var(--heat-1)"></i><i style="background:var(--heat-2)"></i><i style="background:var(--heat-3)"></i><i style="background:var(--heat-4)"></i> More</div>`;
}

async function viewStats() {
  const days = prefs.get('statsDays', '30'), lf = prefs.get('statsLauncher', '');
  const seg = `<div class="seg" id="st-range" role="group" aria-label="Range">${STAT_RANGES.map(([v, l]) => `<button type="button" data-days="${v}" class="${v === days ? 'on' : ''}" aria-pressed="${v === days}">${l}</button>`).join('')}</div>`;
  const srcs = ['', 'minecraft', ...LORDER.filter((l) => l !== 'modrinth' && l !== 'prism')];
  const sel = `<select class="field" id="st-src" aria-label="Source">${srcs.map((l) => `<option value="${l}" ${l === lf ? 'selected' : ''}>${l ? LNAME[l] : 'All sources'}</option>`).join('')}</select>`;
  let s;
  try { s = await swr(statsQuery(), 30000); } catch (e) {
    return `<div class="page-head"><div><h1>Statistics</h1></div><div class="st-ctl">${seg}${sel}</div></div>
      <div class="card empty"><b>Statistics are not available</b>${e.status === 404 ? 'This needs a newer pb-track server.' : esc(e.message)}</div>`;
  }
  statsData = s;
  const st = s.streaks || {};
  const kpi = (ic, k, v, sub) => `<div class="kpi"><div class="k">${k}</div><div class="v">${v}</div><div class="s">${sub}</div></div>`;
  const weekly = s.weekly || [], monthly = s.monthly || [], hist = s.length_hist || [];
  const sumW = weekly.reduce((a, w) => a + (w.secs || 0), 0);
  return `<div class="page-head"><div><h1>Statistics</h1><div class="sub">${esc(s.range_label || '')} · times in ${esc(s.tz || 'local time')}</div></div><div class="st-ctl">${seg}${sel}</div></div>
    <div class="kpis xkpis" style="${balCols(4, 190)}">
      ${kpi('clock', 'Playtime', hrsSplit(s.total_secs), esc(s.range_label || ''))}
      ${kpi('list', 'Sessions', nf.format(s.sessions || 0), s.sessions ? `avg ${dur((s.total_secs || 0) / s.sessions)}` : 'none in this range')}
      ${kpi('flame', 'Current streak', `${st.current ?? 0}<small> day${st.current === 1 ? '' : 's'}</small>`, 'up to today')}
      ${kpi('trophy', 'Longest streak', `${st.longest ?? 0}<small> day${st.longest === 1 ? '' : 's'}</small>`, 'all time')}
    </div>
    <div class="grid-2 section">
      <div class="card chart-card"><div class="ch-head"><div><h3>Genres and tags</h3></div></div>${tagBars(s)}</div>
      <div class="card chart-card"><div class="ch-head"><div><h3 data-tip="Closer to the dashed line means steadier frame pacing. Bigger dots, more hours.">Avg FPS vs 1% low</h3></div></div>${fpsScatter(s.perf || [])}</div>
    </div>
    <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Performance by game</h3><div class="ch-sub">Sessions with telemetry only</div></div></div>
      <div id="st-statsPerf">${(s.perf || []).length ? STAT_TABLES.statsPerf() : '<div class="empty"><b>No telemetry in this range</b>FPS, load and temperatures appear once games are played with telemetry on.</div>'}</div></div></div>
    <div class="section"><div class="card chart-card"><div class="ch-head"><div><h3>Weekly playtime</h3><div class="ch-sub">Last 26 weeks (Monday start) · ${esc(hrs(sumW))}</div></div></div>
      ${vbars(weekly, (w) => w.secs || 0, (w) => `<b>Week of ${tipEsc(w.label)}</b><br>${esc(dur(w.secs))}`, (w, i) => ((weekly.length - 1 - i) % 4 === 0 ? esc(w.label) : ''))}</div></div>
    <div class="grid-2 even section">
      <div class="card chart-card"><div class="ch-head"><div><h3>Monthly playtime</h3><div class="ch-sub">Last 12 months</div></div></div>
        ${vbars(monthly, (m) => m.secs || 0, (m) => `<b>${tipEsc(m.label)}</b><br>${esc(dur(m.secs))}`, (m) => esc(String(m.label || '').split(' ')[0]))}</div>
      <div class="card chart-card"><div class="ch-head"><div><h3>Session length</h3><div class="ch-sub">${esc(s.range_label || '')}</div></div></div>
        ${vbars(hist, (h) => h.count || 0, (h) => `<b>${tipEsc(h.label)}</b><br>${plural(h.count || 0, 'session')}`, (h) => esc(h.label))}</div>
    </div>
    <div class="section"><div class="card chart-card"><div class="ch-head"><div><h3>When you play</h3><div class="ch-sub">Weekday × hour, ${esc(s.tz || 'local time')}</div></div></div>${whHeat(s.heatmap)}</div></div>
    <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Cadence</h3></div></div>
      <div id="st-statsCad">${(s.cadence || []).length ? STAT_TABLES.statsCad() : '<div class="empty"><b>No sessions in this range</b></div>'}</div></div></div>`;
}

afterRender.stats = () => {
  const page = $('#main .page');
  page.addEventListener('click', (e) => {
    const r = e.target.closest('[data-days]');
    if (r) { if (!r.classList.contains('on')) { prefs.set('statsDays', r.dataset.days); render({ soft: true }); } return; }
    const th = e.target.closest('[data-tsort]');
    if (th && statsData) {
      const pk = th.dataset.pk, k = th.dataset.tsort;
      const st = prefs.get(pk, {});
      prefs.set(pk, st.k === k ? { k, d: -st.d } : { k, d: k === 'name' || k === 'last_label' ? 1 : -1 });
      $(`#st-${pk}`).innerHTML = STAT_TABLES[pk]();
      $(`#st-${pk} [data-tsort="${k}"]`)?.focus();
    }
  });
  page.addEventListener('keydown', (e) => { if (e.target.matches('[data-tsort]') && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); e.target.click(); } });
  $('#st-src')?.addEventListener('change', (e) => { prefs.set('statsLauncher', e.target.value); render({ soft: true }); });
};

// ---------- command palette ----------
const pal = $('#palette'), palQ = $('#palette-q'), palList = $('#palette-list');
let palItems = [], palSel = 0;

function score(text, q) {
  text = text.toLowerCase();
  if (!q) return 1;
  const i = text.indexOf(q);
  if (i === 0) return 100 - text.length / 100;
  if (i > 0) return 60 - i;
  let ti = 0;
  for (const c of q) { ti = text.indexOf(c, ti); if (ti < 0) return 0; ti++; }
  return 10;
}

async function buildPalette() {
  const q = palQ.value.trim().toLowerCase();
  const games = await allGames().catch(() => []);
  const views = [
    { t: 'Overview', i: 'home', go: '#/' }, { t: 'Library', i: 'grid', go: '#/library' },
    { t: 'Sessions', i: 'clock', go: '#/sessions' }, { t: 'Statistics', i: 'chart', go: '#/stats' }, { t: 'Manage', i: 'sliders', go: '#/manage' }, { t: 'Settings', i: 'gear', go: '#/settings' },
    ...(platforms || []).filter((p) => p.has_data || PLAT_ALWAYS.includes(p.id)).map((p) => ({ t: `${p.label} platform`, i: PICON[p.id] || 'p-box', x: p.total_secs ? hrs(p.total_secs) : '', go: `#/platform/${p.id}` })),
  ].map((v) => ({ ...v, grp: 'Views', s: score(v.t, q) }));
  const gs = games.filter((g) => g.kind !== 'rollup').map((g) => ({ t: g.name, img: g.icon, x: hrs(g.total_secs), go: gameHref(g.id), grp: 'Games', s: score(g.name, q) }));
  const links = games.filter((g) => g.roblox_url && g.kind === 'roblox').map((g) => ({ t: `Open ${g.name} on Roblox`, i: 'ext', url: g.roblox_url, grp: 'Roblox pages', s: q ? score(g.name, q) * 0.9 : 0 }));
  const acts = [
    { t: 'Export sessions as CSV', i: 'download', url: '/api/export.csv', same: true },
    { t: 'Export everything as JSON', i: 'download', url: '/api/export.json', same: true },
    { t: 'Export state bundle (with artwork)', i: 'download', url: '/api/bundle/export?media=1', same: true },
  ].map((a) => ({ ...a, grp: 'Actions', s: score(a.t, q) }));
  let all = [...views, ...gs, ...links, ...acts].filter((x) => x.s > 0);
  if (q) all.sort((a, b) => b.s - a.s);
  palItems = all.slice(0, 40);
  palSel = 0;
  drawPalette();
}

function drawPalette() {
  let html = '', grp = '';
  palItems.forEach((it, i) => {
    if (it.grp !== grp && !palQ.value.trim()) { grp = it.grp; html += `<div class="grp">${grp}</div>`; }
    html += `<div class="pitem ${i === palSel ? 'sel' : ''}" data-i="${i}" role="option">${it.img ? img(it.img, '', '', mono(it.t)) : `<span class="ico">${icon(it.i)}</span>`}<span class="t">${esc(it.t)}</span><span class="x">${esc(it.x || (it.url && !it.same ? '↗' : ''))}</span></div>`;
  });
  palList.innerHTML = html || '<div class="empty">No matches</div>';
  palList.querySelector('.sel')?.scrollIntoView({ block: 'nearest' });
}

function runPalette(it) {
  if (!it) return;
  closePalette();
  if (it.go) { if (location.hash === it.go) render(); else location.hash = it.go; }
  else if (it.url && it.same) location.href = it.url;
  else if (it.url) window.open(it.url, '_blank', 'noopener,noreferrer');
}

function openPalette() { pal.hidden = false; palQ.value = ''; buildPalette(); palQ.focus(); }
function closePalette() { pal.hidden = true; }

document.addEventListener('keydown', (e) => {
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); pal.hidden ? openPalette() : closePalette(); return; }
  if (pal.hidden) return;
  if (e.key === 'Escape') { closePalette(); }
  else if (e.key === 'ArrowDown') { e.preventDefault(); palSel = Math.min(palItems.length - 1, palSel + 1); drawPalette(); }
  else if (e.key === 'ArrowUp') { e.preventDefault(); palSel = Math.max(0, palSel - 1); drawPalette(); }
  else if (e.key === 'Enter') { e.preventDefault(); runPalette(palItems[palSel]); }
});
palQ.addEventListener('input', buildPalette);
palList.addEventListener('click', (e) => { const p = e.target.closest('.pitem'); if (p) runPalette(palItems[Number(p.dataset.i)]); });
palList.addEventListener('mousemove', (e) => { const p = e.target.closest('.pitem'); if (p && Number(p.dataset.i) !== palSel) { palSel = Number(p.dataset.i); drawPalette(); } });
pal.addEventListener('mousedown', (e) => { if (e.target === pal) closePalette(); });
$('#open-palette').addEventListener('click', openPalette);
if (/Mac|iPhone|iPad/.test(navigator.platform)) $('#kbd-hint').textContent = '⌘K';

document.addEventListener('click', (e) => {
  const c = e.target.closest('[data-href]');
  if (c && !e.target.closest('a, button')) location.hash = c.dataset.href.replace(/^#/, '');
});
document.addEventListener('keydown', (e) => {
  const c = e.target.closest && e.target.closest('[data-href]');
  if (c && e.key === 'Enter' && e.target === c) location.hash = c.dataset.href.replace(/^#/, '');
});

// ---------- boot ----------
loadTheme();
applyMode();
// The first live poll brings the [ui] settings (Poweruser) before the first render.
pollLive().finally(() => {
  setInterval(pollLive, 1000);
  setInterval(tickTimers, 250);
  render();
});
