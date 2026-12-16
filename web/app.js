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
const fmtMs = (v) => (v == null ? '—' : `${(Math.round(v * 10) / 10).toFixed(1)} ms`);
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
  if (m > 0) return `${m} min`;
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
  if (!r.ok) throw new Error(j.error || `${r.status} ${r.statusText}`);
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
      if (JSON.stringify(j) === c.s || location.hash !== route || $('.sperf') || document.activeElement?.closest?.('#main input, #main select')) return;
      render({ soft: true });
    }).catch(() => {});
  }
  return c.j;
}
const post = (p, body) => api(p, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });

function toast(msg, err = false) {
  const t = document.createElement('div');
  t.className = 'toast' + (err ? ' err' : '');
  t.textContent = msg;
  $('#toasts').appendChild(t);
  setTimeout(() => { t.style.opacity = '0'; t.style.transition = 'opacity .3s'; }, 3200);
  setTimeout(() => t.remove(), 3600);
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

// ---------- interface mode (Experimental UI / Poweruser, from config.toml [ui]) ----------
const XUI = () => (live.ui ? live.ui.experimental_ui !== false : prefs.get('xuiBoot', true));
const PU = () => !!(live.ui && live.ui.poweruser);
const UI = (k, d) => (live.ui && live.ui[k] != null ? live.ui[k] : d);

function applyMode() {
  const x = XUI();
  document.body.classList.toggle('xui', x);
  document.body.classList.toggle('pu', PU());
  prefs.set('xuiBoot', x);
  if (x) loadPlatforms(); else renderPlatforms();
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
  if (!XUI()) { if (el._html !== '') { el.innerHTML = ''; el._html = ''; } return; }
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
      if (before && before.experimental_ui !== l.ui?.experimental_ui && !$('.sperf') && !location.hash.startsWith('#/settings')) render({ soft: true });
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
    live = { running: false, items: [], offline: true };
  }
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

function tickTimers() {
  const n = nowSec();
  $$('.js-timer').forEach((el) => { el.textContent = clock(n - Number(el.dataset.start)); });
}

function renderSideLive() {
  const foot = $('#side-foot');
  if (live.offline) foot.innerHTML = '<span class="dot bad"></span><span>Dashboard offline</span>';
  else if (live.running) foot.innerHTML = `<span class="dot ok"></span><span>Daemon running · pid ${esc(live.pid)}</span>`;
  else foot.innerHTML = '<span class="dot bad"></span><span>Daemon not running</span>';
  const main = live.items[0];
  $('#side-live').innerHTML = main
    ? `<a class="mini" href="${gameHref(main.id)}">${img(main.icon, '', main.name, mono(main.name))}<div class="t"><div class="n">${esc(main.name)}</div><div class="c"><span class="js-timer" data-start="${main.started_at}">--:--:--</span></div></div><span class="dot live"></span></a>`
    : '';
}

function heroHTML() {
  const main = live.items[0];
  if (!main) {
    const sub = live.running ? 'pb-track is watching for games in the background.' : (live.offline ? 'Can’t reach the dashboard server.' : 'Start it with <code>systemctl --user start pb-track</code>.');
    return `<section class="hero" id="hero"><div class="bg" style="background:radial-gradient(circle at 20% 30%, #2a3270, transparent 60%), radial-gradient(circle at 80% 70%, #3a1e4a, transparent 55%)"></div>
      <div class="hero-in"><div class="art" style="display:grid;place-items:center;background:var(--raised);color:var(--faint)">${icon('moon').replace('<svg', '<svg style="width:40px;height:40px"')}</div>
      <div><div class="eyebrow idle"><span class="dot"></span>Live now</div><h2>Nothing running</h2><div class="meta">${sub}</div></div><div></div></div></section>`;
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
        <div class="eyebrow"><span class="dot live"></span>Live now${main.in_menus ? ' · in the Sober menu' : ''}</div>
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
const routes = { '': viewOverview, library: viewLibrary, sessions: viewSessions, game: viewGame, manage: viewManage, settings: viewSettings, platform: viewPlatform };

function parseHash() {
  const h = location.hash.replace(/^#\/?/, '');
  const [r, ...rest] = h.split('/');
  return { r: r || '', arg: rest.length ? decodeURIComponent(rest.join('/')) : null };
}

/** Every route works in both layouts; only the Overview has its own Experimental version. */
function routeFn(r) {
  if (r === '' && XUI()) return viewOverviewX;
  return routes[r] || viewOverview;
}

async function render(opts = {}) {
  const { r, arg } = parseHash();
  const fn = routeFn(r);
  const token = ++renderToken;
  $$('.nav a').forEach((a) => a.classList.toggle('on', a.dataset.route === (r === 'game' ? 'library' : (r || 'overview'))));
  $$('#side-plat [data-plat]').forEach((a) => a.classList.toggle('on', r === 'platform' && a.dataset.plat === arg));
  const y = window.scrollY;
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

async function viewOverview() {
  const lf = prefs.get('insLauncher', '');
  const [s, ins] = await Promise.all([api('/api/summary'), api('/api/insights' + (lf ? `?launcher=${lf}` : ''))]);
  insightsCache = ins;
  const tracked = s.tracked_secs, base = s.baseline_secs, total = s.total_secs || 1;
  const mp = s.most_played;
  const kpis = `<div class="kpis">
    <div class="kpi"><div class="k">${icon('clock')}Total playtime</div><div class="v">${hrsSplit(s.total_secs)}</div>
      <div class="split" data-tip="<b>${esc(hrs(tracked))}</b> tracked · <b>${esc(hrs(base))}</b> historical baseline (before tracking)"><i style="width:${(tracked / total) * 100}%;background:var(--accent)"></i><i style="width:${(base / total) * 100}%;background:var(--raised-2)"></i></div>
      <div class="s">${hrs(tracked)} tracked · ${hrs(base)} baseline</div></div>
    <div class="kpi"><div class="k">${icon('layers')}Tracked sessions</div><div class="v">${hrsSplit(tracked)}</div><div class="s">${hrs(s.live_secs)} live · ${hrs(s.backfill_secs)} from Sober logs</div></div>
    <div class="kpi"><div class="k">${icon('list')}Sessions played</div><div class="v">${nf.format(s.sessions)}</div><div class="s">avg ${dur(s.avg_secs)} per session</div></div>
    <div class="kpi"><div class="k">${icon('trophy')}Longest session</div><div class="v">${s.longest ? esc(dur(s.longest.secs)) : '—'}</div><div class="s">${s.longest ? `${esc(s.longest.game)} · ${esc(s.longest.date)}` : 'no sessions yet'}</div></div>
    <div class="kpi"><div class="k">${icon('flame')}Daily streak</div><div class="v">${s.streak_current}<small> day${s.streak_current === 1 ? '' : 's'}</small></div><div class="s">longest ${s.streak_longest} day${s.streak_longest === 1 ? '' : 's'}</div></div>
    <div class="kpi"><div class="k">${icon('clock')}Today</div><div class="v">${hrsSplit(s.today_secs)}</div><div class="s">${hrs(s.week_secs)} this week</div></div>
    ${mp ? `<div class="kpi most" role="link" tabindex="0" data-href="${gameHref(mp.id)}">${img(mp.icon, 'icon-img', mp.name, mono(mp.name))}<div style="min-width:0;flex:1"><div class="k">${icon('trophy')}Most played</div><div class="v">${esc(mp.name)}</div><div class="s" style="display:flex;gap:10px;align-items:center">${hrs(mp.secs)} ${mp.roblox_url ? ext(mp.roblox_url) : ''}</div></div></div>` : ''}
  </div>`;

  const launcherOpts = ['', ...LORDER].map((l) => `<option value="${l}" ${l === lf ? 'selected' : ''}>${l ? LNAME[l] : 'All sources'}</option>`).join('');
  const peak = ins.peak_hour;
  return `
    <div class="page-head"><div><h1>Overview</h1><div class="sub">Everything you’ve played · times in ${esc(s.timezone)}</div></div>
      ${XUI() ? '' : `<div class="export-row"><a class="btn" href="/api/export.csv">${icon('download')}CSV</a><a class="btn" href="/api/export.json">${icon('download')}JSON</a></div>`}</div>
    ${heroHTML()}
    ${kpis}
    <div class="section"><div class="section-head"><h2>Habits</h2>
      <div style="display:flex;gap:10px;align-items:center"><span class="hint">Live + backfilled sessions only, split at local midnight</span><select class="field" id="ins-launcher">${launcherOpts}</select></div></div>
      <div class="grid-2">
        <div class="card chart-card"><div class="ch-head"><div><h3>Time of day</h3><div class="ch-sub">${peak != null ? `Peak hour ${pad2(peak)}:00–${pad2((peak + 1) % 24)}:00` : 'No tracked sessions yet'}</div></div>
          ${ins.archetype ? `<span class="archetype">${icon('moon')}${esc(ins.archetype)}</span>` : ''}</div>${hoursChart(ins.hours, peak)}</div>
        <div class="card chart-card"><div class="ch-head"><div><h3>Day of week</h3><div class="ch-sub">Total hours per weekday</div></div></div>${dowChart(ins.dow)}</div>
      </div>
      <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Activity</h3><div class="ch-sub">Daily playtime over the past year</div></div></div>${heatmap(ins.heatmap)}</div>
      <div class="card chart-card" style="margin-top:12px" id="stack-card">${stackCardInner(ins)}</div>
    </div>`;
}

function stackCardInner(ins) {
  const mode = prefs.get('stackMode', 'daily');
  const off = prefs.get('stackOff', []);
  const ls = ins.launchers.length ? ins.launchers : [];
  const legend = ls.map((l) => `<button data-l="${l}" class="${off.includes(l) ? 'off' : ''}"><i style="background:${lc(l)}"></i>${LNAME[l] || l}</button>`).join('');
  const sub = { daily: 'Last 30 days', weekly: 'Last 26 weeks', monthly: 'Last 12 months' }[mode];
  return `<div class="ch-head"><div><h3>Playtime over time</h3><div class="ch-sub">${sub} · stacked by source</div></div>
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
  return `<button class="btn sm ghost" data-upload="${esc(g.id)}" data-kind="icon" title="Upload square icon">${icon('image')}Icon</button><button class="btn sm ghost" data-upload="${esc(g.id)}" data-kind="banner" title="Upload 16:9 banner">${icon('upload')}Banner</button>`;
}

function libBody() {
  const { gs, ranked } = sortedGames();
  if (!gs.length) return '<div class="card empty"><b>No games yet</b>Play something, import your historical baseline or read past Sober logs (<code>pb-track backfill</code>).</div>';
  if (prefs.get('libView', 'grid') === 'grid') {
    return `<div class="lib-grid">${gs.map((g) => {
      const col = lc(g.launcher);
      const sub = g.kind === 'rollup' ? `${g.experiences} experiences` : `${nf.format(g.sessions)} session${g.sessions === 1 ? '' : 's'}${g.sessions ? ` · avg ${dur(g.avg_secs)}` : ''}`;
      const link = g.kind === 'rollup' ? `<button class="btn sm ghost" data-unroll="1">${icon('layers')}Show experiences</button>` : (g.roblox_url ? ext(g.roblox_url) : artButtons(g));
      return `<article class="gcard">
        <a class="ban" href="${gameHref(g.id)}" ${g.kind === 'rollup' ? 'data-unroll="1"' : ''}>${img(g.banner, '', g.name, mono(g.name, true))}<span class="rank">#${ranked.get(g.id)}</span><span class="hrs">${hrs(g.total_secs)}</span>${img(g.icon, 'ic icon-img', '', mono(g.name))}</a>
        <div class="body"><a class="title" href="${gameHref(g.id)}" ${g.kind === 'rollup' ? 'data-unroll="1"' : ''}>${esc(g.name)}</a>
          <div class="row">${pill(g.launcher, g.runner)}<span>${(g.share * 100).toFixed(1)}% of total</span></div>
          <div class="share" style="--pc:${col}"><i style="width:${Math.max(1, g.share * 100)}%"></i></div>
          <div class="row"><span>${sub}${M('avg_fps') && g.avg_fps != null ? ` · <span class="fps-tag" data-tip="Average FPS over sessions with FPS data">${fmtFps(g.avg_fps)} FPS</span>` : ''}</span><span data-tip="First played ${esc(g.first_played_label || '')}">${g.last_played_label ? esc(g.last_played_label) : esc(g.first_played_label || '')}</span></div>
          <div class="foot">${link}${g.baseline_secs && g.tracked_secs ? `<span class="tag" data-tip="${esc(hrs(g.baseline_secs))} baseline + ${esc(hrs(g.tracked_secs))} tracked">+${hrs(g.tracked_secs)} tracked</span>` : ''}</div>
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

afterRender.library = () => {
  const body = $('#lib-body');
  const redraw = () => { body.innerHTML = libBody(); };
  $('#lib-view').addEventListener('click', (e) => { const b = e.target.closest('[data-v]'); if (!b) return; prefs.set('libView', b.dataset.v); $$('#lib-view button').forEach((x) => x.classList.toggle('on', x === b)); redraw(); });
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
    toast(`${uploadTarget.kind === 'icon' ? 'Icon' : 'Banner'} updated`);
    gamesCache = null;
    render();
  } catch (err) { toast(err.message, true); }
});

// ---------- game detail ----------
async function viewGame(id) {
  const g = await swr(`/api/games/${encodeURIComponent(id)}`);
  gameData = g;
  const ins = g.insights;
  const links = [];
  if (g.roblox_url) links.push(ext(g.roblox_url));
  if (g.secondary_url) links.push(ext(g.secondary_url, 'Archived original'));
  const stat = (k, v, s = '', cls = '') => `<div class="kpi ${cls}"><div class="k">${k}</div><div class="v">${v}</div>${s ? `<div class="s">${s}</div>` : ''}</div>`;
  const sess = g.session_list;
  return `<a class="back" href="#/library" onclick="if(history.length>1){history.back();return false}">${icon('back')}Back</a>
    <section class="dhero"><div class="bg" style="background-image:url('${esc(g.banner)}')"></div>
      <div class="dhero-in"><div class="who">${img(g.icon, 'ic', g.name, mono(g.name))}<div style="min-width:0">
        <div style="display:flex;gap:8px;align-items:center;flex-wrap:wrap">${pill(g.launcher, g.runner)}${g.place_ids?.length ? g.place_ids.map((p) => `<span class="tag">place ${p}</span>`).join('') : ''}${g.raw_name ? `<span class="tag">${esc(g.raw_name)}</span>` : ''}</div>
        <h1>${esc(g.name)}</h1>
        <div class="links">${links.join('')}${artButtons(g)}${XUI() && platformOf(g) !== g.launcher && platformOf(g) ? `<a class="link-ext" href="#/platform/${platformOf(g)}">${esc(LNAME[platformOf(g)] || platformOf(g))} overview ${icon('chev-r')}</a>` : ''}</div></div></div>
        ${img(g.banner, 'wide', '', mono(g.name, true))}</div></section>
    <div class="stat-row">
      ${stat('Total playtime', hrsSplit(g.total_secs), g.baseline_secs ? `${hrs(g.baseline_secs)} historical baseline` : '')}
      ${stat('Tracked', hrsSplit(g.tracked_secs), 'live + from Sober logs')}
      ${stat('Sessions', nf.format(g.sessions))}
      ${stat('Average session', g.sessions ? esc(dur(g.avg_secs)) : '—')}
      ${stat('Longest session', g.longest_secs ? esc(dur(g.longest_secs)) : '—')}
      ${M('avg_fps') ? stat('Avg FPS', fmtFps(g.avg_fps), g.avg_fps != null ? 'weighted by measured time' : 'no FPS data yet') : ''}
      ${stat('First played', esc(g.first_played_label || '—'), '', 'kpi-date')}
      ${stat('Last played', esc(g.last_played_label || '—'), '', 'kpi-date')}
    </div>
    ${XUI() ? gameGraphHTML(g) : ''}
    ${gamePerfHTML(g.perf)}
    ${gameServersHTML(g)}
    <div class="section"><div class="grid-2">
      <div class="card chart-card"><div class="ch-head"><div><h3>Time of day</h3><div class="ch-sub">${ins.peak_hour != null ? `Usually around ${pad2(ins.peak_hour)}:00` : 'No tracked sessions yet'}</div></div>${ins.archetype ? `<span class="archetype">${icon('moon')}${esc(ins.archetype)}</span>` : ''}</div>${hoursChart(ins.hours, ins.peak_hour)}</div>
      <div class="card chart-card"><div class="ch-head"><div><h3>Day of week</h3></div></div>${dowChart(ins.dow)}</div>
    </div>
    <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Last 30 days</h3></div></div>${stackedChart(ins.stacked.daily, ins.launchers, [])}</div>
    <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Activity</h3></div></div>${heatmap(ins.heatmap)}</div></div>
    <div class="section"><div class="section-head"><h2>Sessions</h2><span class="hint">${sess.length} session${sess.length === 1 ? '' : 's'}</span></div>
      ${sess.length ? sessionGroups(sess) : '<div class="card empty"><b>No timestamped sessions</b>Only historical baseline time so far (from before tracking began).</div>'}</div>`;
}
afterRender.game = () => {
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
  const toggle = `<label class="toggle"><input type="checkbox" id="srv-track" data-id="${esc(g.id)}" ${g.track_servers !== false ? 'checked' : ''}><span class="sw"></span>Track servers</label>`;
  if (!list.length) {
    // Only offer the switch where it matters: games that can have servers.
    return g.kind === 'app' ? `<div class="section"><div class="section-head"><h2>Servers</h2>${toggle}</div>
      <div class="card"><div class="empty" style="padding:18px"><b>No servers yet</b>Multiplayer servers and matches show up here while you play.</div></div></div>` : '';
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
  return `<span class="delta ${flat ? 'flat' : good ? 'up' : 'down'}">${pct > 0 ? '+' : ''}${fmt1(pct)}% ${esc(label)}</span>`;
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
    <div class="card gperf">${fps ? `<div class="perf-stats">${fps}</div>` : ''}${deltaHTML}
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

/** Experimental layout: one expandable card per session. The whole card opens
 *  its graph; the name links to the game and the actions stay on the right. */
function sessionCard(s) {
  const lname = LNAME[s.session_launcher || s.launcher] || s.launcher_label || '';
  const meta = joinS(
    `${esc(s.when_label || s.date_label)} – ${esc(s.end_clock || '')}`,
    esc(dur(s.duration_secs)),
    M('avg_fps') && s.perf?.avg_fps != null ? `<b>${fmtFps(s.perf.avg_fps)}</b> avg FPS` : null,
    M('p1_low') && s.perf?.p1_low_fps != null ? `${fmtFps(s.perf.p1_low_fps)} 1% low` : null,
    esc(lname),
  );
  const acts = s.open ? '' : `<button class="btn icon sm ghost" data-split="${esc(s.id)}" data-tip="Split this session">${icon('scissors')}</button><button class="btn icon sm ghost danger" data-del="${esc(s.id)}" data-tip="Delete this session">${icon('trash')}</button>`;
  return `<div class="srow xcard" data-sid="${esc(s.id)}" tabindex="0" role="button" aria-label="Performance of ${esc(s.game)}">
    ${img(s.icon, 'icon-img', '', mono(s.game))}
    <div class="what"><div class="n"><a href="${gameHref(s.game_id)}">${esc(s.game)}</a>${s.instance ? ` <span class="faint">· ${esc(s.instance)}</span>` : ''}</div>
      <div class="d">${meta}</div>${serverChips(s.servers)}</div>
    <div class="tags">${envTags(s.env)}${s.open ? '<span class="live-badge"><span class="dot live"></span>LIVE</span>' : ''}${s.source === 'backfill' ? '<span class="tag" data-tip="Rebuilt from Sober logs">from logs</span>' : ''}</div>
    <div class="acts">${acts}<button class="btn icon sm ghost chev" data-perf="${esc(s.id)}" aria-expanded="false" data-tip="Performance graph">${icon('chev')}</button></div>
  </div>`;
}

function sessionRow(s) {
  if (XUI()) return sessionCard(s);
  const link = s.roblox_url ? ext(s.roblox_url, 'Roblox') : '';
  return `<div class="srow" data-sid="${esc(s.id)}">
    ${img(s.icon, 'icon-img', '', mono(s.game))}
    <div class="what"><div class="n"><a href="${gameHref(s.game_id)}">${esc(s.game)}</a></div>
      <div class="d">${esc(s.game)} played for <b>${esc(durLong(s.duration_secs))}</b> from ${esc(s.time_range)} on ${esc(s.date_label)}${M('avg_fps') && s.perf?.avg_fps != null ? ` · <b>${fmtFps(s.perf.avg_fps)}</b> avg FPS` : ''}${M('p1_low') && s.perf?.p1_low_fps != null ? ` · ${fmtFps(s.perf.p1_low_fps)} 1% low` : ''}</div>${serverChips(s.servers)}</div>
    <div class="tags">${envTags(s.env)}${s.open ? '<span class="live-badge"><span class="dot live"></span>LIVE</span>' : ''}${s.source === 'backfill' ? '<span class="tag" data-tip="Rebuilt from Sober logs">backfill</span>' : ''}${pill(s.launcher)}${link}</div>
    <div class="acts">${s.perf || s.open ? `<button class="btn icon sm ghost" data-perf="${esc(s.id)}" data-tip="Performance">${icon('pulse')}</button>` : ''}${s.open ? '' : `<button class="btn icon sm ghost" data-split="${esc(s.id)}" data-tip="Split this session">${icon('scissors')}</button><button class="btn icon sm ghost danger" data-del="${esc(s.id)}" data-tip="Delete this session">${icon('trash')}</button>`}</div>
  </div>`;
}

/** "on play.example.org 1h 02m · other.net 12m" under a session. */
function serverChips(list) {
  if (!list || !list.length) return '';
  const shown = list.slice(0, 3).map((x) => `<span class="srv-chip${x.open ? ' live' : ''}" data-tip="${esc(x.time_range)}">${esc(x.label)} <span class="faint">${esc(dur(x.duration_secs))}</span></span>`).join('');
  return `<div class="srv-chips"><span class="faint">on</span>${shown}${list.length > 3 ? `<span class="faint">+${list.length - 3} more</span>` : ''}</div>`;
}

function sessionGroups(list) {
  const groups = [];
  for (const s of list) {
    const day = s.start_local.slice(0, 10);
    let g = groups[groups.length - 1];
    if (!g || g.day !== day) { g = { day, items: [], secs: 0 }; groups.push(g); }
    g.items.push(s);
    g.secs += s.duration_secs;
  }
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
  const srcs = XUI() ? ['', 'minecraft', ...LORDER.filter((l) => l !== 'modrinth' && l !== 'prism')] : ['', ...LORDER];
  const lopts = srcs.map((l) => `<option value="${l}" ${l === f.launcher ? 'selected' : ''}>${l ? LNAME[l] : 'All sources'}</option>`).join('');
  return `<div class="page-head"><div><h1>Sessions</h1><div class="sub" id="sess-sub"></div></div>
      ${XUI() ? '' : `<div class="export-row"><a class="btn" href="/api/export.csv">${icon('download')}Export CSV</a><a class="btn" href="/api/export.json">${icon('download')}Export JSON</a></div>`}</div>
    <div class="filters">
      <select class="field" id="f-game">${gopts}</select>
      <select class="field" id="f-launcher">${lopts}</select>
      <input class="field" type="date" id="f-from" value="${esc(f.from)}" title="From">
      <input class="field" type="date" id="f-to" value="${esc(f.to)}" title="To">
      <button class="btn ghost" id="f-clear">Clear</button>
    </div>
    <div id="sess-body"></div>`;
}

function drawSessions() {
  $('#sess-sub').textContent = `${nf.format(sessState.total)} sessions · ${dur(sessState.total_secs)} · 24-hour local time`;
  const more = sessState.offset < sessState.total ? `<div style="text-align:center;margin-top:16px"><button class="btn" id="sess-more">Load more (${nf.format(sessState.total - sessState.offset)} left)</button></div>` : '';
  $('#sess-body').innerHTML = sessState.list.length ? sessionGroups(sessState.list) + more : '<div class="card empty" style="margin-top:18px"><b>No sessions match</b>Try clearing the filters.</div>';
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
  const stat = (key, k, v, s) => (M(key) ? `<div class="pst"><span class="k">${k}</span><span class="v">${v}</span>${s ? `<span class="s">${s}</span>` : ''}</div>` : '');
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
    PU() && unf && t.unfiltered_source ? `${nf.format(t.unfiltered_source.rows)} log rows from ${t.unfiltered_source.files} file${t.unfiltered_source.files === 1 ? '' : 's'}` : null, 'hover for values') : '';
  const chart = M('session_chart') ? `<div class="perf-chart-head"><div class="legend">${pills}</div><div class="pch-r"><span class="hint">${hint}</span>${modes}</div></div>
    ${rows.length ? perfChart(t, off) : `<div class="empty" style="padding:18px"><b>No telemetry for this session</b>${t.open ? 'Samples appear here within a few seconds.' : 'Sessions rebuilt from logs and older sessions have none.'}</div>`}` : '';
  const srv = (t.servers || []).length ? `<div class="perf-srv"><span class="lbl">Servers</span>${t.servers.map((x) => `<span class="srv-chip">${esc(x.label)} <span class="faint">${esc(dur(x.duration_secs))}${M('avg_fps') && x.avg_fps != null ? ` · ${fmtFps(x.avg_fps)} FPS` : ''}</span></span>`).join('')}</div>` : '';
  // The graph leads in the Experimental layout; the classic one keeps stats first.
  box.innerHTML = XUI() ? `${chart}${env}${srv}<div class="perf-stats">${stats}</div>` : `${env}${srv}<div class="perf-stats">${stats}</div>${chart}`;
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

// ---------- manage ----------
async function viewManage() {
  const m = await api('/api/manage');
  const appOpts = (self) => `<option value="">—</option>` + m.apps.filter((a) => a.id !== self).map((a) => `<option value="${esc(a.id)}">${esc(a.name)}</option>`).join('');
  const rbxOpts = (self) => `<option value="">—</option>` + m.roblox.filter((a) => a.id !== self).map((a) => `<option value="${esc(a.id)}">${esc(a.name)}</option>`).join('');
  const apps = m.apps.map((a) => `<tr class="mg-row ${a.ignored ? 'ignored' : ''}">
      <td><div class="gname">${img(a.icon, 'icon-img', '', mono(a.name))}<div style="min-width:0"><input class="field" data-alias="${esc(a.id)}" value="${esc(a.name)}" data-orig="${esc(a.name)}" placeholder="${esc(a.raw_name)}" title="Display name (alias)"></div></div></td>
      <td><div>${esc(a.raw_name)}</div><div class="mg-path" title="${esc(a.exe_path || '')}">${esc(a.exe_path || a.id)}</div>${a.merged_from.length ? `<div class="faint" style="font-size:11px">merged: ${a.merged_from.map(esc).join(', ')}</div>` : ''}</td>
      <td>${pill(a.launcher, a.runner)}</td>
      <td class="r">${hrs(a.total_secs)}</td>
      <td><label class="toggle"><input type="checkbox" data-ignore="${esc(a.id)}" ${a.ignored ? 'checked' : ''}><span class="sw"></span>Ignore</label></td>
      <td><select class="field" data-merge="${esc(a.id)}" title="Merge into another game">${appOpts(a.id)}</select></td>
      <td class="r" style="white-space:nowrap">${artButtons(a)}</td></tr>`).join('');
  const rbx = m.roblox.map((a) => `<tr class="mg-row ${a.hidden ? 'ignored' : ''}">
      <td><div class="gname">${img(a.icon, 'icon-img', '', mono(a.name))}<input class="field" data-alias="${esc(a.id)}" value="${esc(a.name)}" data-orig="${esc(a.name)}" title="Display name"></div></td>
      <td>${a.place_ids.map((p) => `<span class="tag">${p}</span>`).join(' ')}</td>
      <td style="white-space:nowrap">${ext(a.roblox_url, 'Roblox')} ${a.secondary_url ? ext(a.secondary_url, 'Archive') : ''}</td>
      <td class="r">${hrs(a.total_secs)}</td>
      <td><label class="toggle"><input type="checkbox" data-ignore="${esc(a.id)}" ${a.hidden ? 'checked' : ''}><span class="sw"></span>Hide</label></td>
      <td><select class="field" data-merge="${esc(a.id)}" title="Merge into another experience">${rbxOpts(a.id)}</select></td></tr>`).join('');
  return `<div class="page-head"><div><h1>Manage</h1><div class="sub">Rename, ignore and merge what pb-track discovered. Changes apply immediately.</div></div></div>
    <div class="section" style="margin-top:0"><div class="section-head"><h2>Executables</h2><span class="hint">${m.apps.length} discovered · launcher UIs, Wine helpers and OpenDeck plugins are filtered automatically</span></div>
      <div class="card" style="overflow:auto">${m.apps.length ? `<table class="tbl"><thead><tr><th>Name</th><th>Executable</th><th>Source</th><th class="r">Total</th><th>Ignore</th><th>Merge into</th><th class="r">Artwork</th></tr></thead><tbody>${apps}</tbody></table>` : '<div class="empty"><b>No executables yet</b>Wine/Proton and native games appear here once you play them.</div>'}</div></div>
    <div class="section"><div class="section-head"><h2>Roblox experiences</h2><span class="hint">${m.roblox.length} experiences · several place ids can belong to one game</span></div>
      <div class="card" style="overflow:auto">${m.roblox.length ? `<table class="tbl"><thead><tr><th>Name</th><th>Place ids</th><th>Links</th><th class="r">Total</th><th>Hide</th><th>Merge into</th></tr></thead><tbody>${rbx}</tbody></table>` : '<div class="empty"><b>No experiences yet</b>Run <code>pb-track import-baseline</code> or join a game in Sober.</div>'}</div></div>
    <div class="section"><div class="section-head"><h2>Data</h2><span class="hint">${m.media[0]} icons · ${m.media[1]} banners cached</span></div>
      <div class="card pad export-row"><a class="btn" href="/api/export.json">${icon('download')}Export JSON</a><a class="btn" href="/api/export.csv">${icon('download')}Export CSV</a><button class="btn" id="media-refresh">${icon('refresh')}Fetch missing artwork</button></div></div>`;
}

afterRender.manage = () => {
  const save = async (inp) => {
    const v = inp.value.trim();
    if (v === inp.dataset.orig) return;
    try { await post('/api/games/alias', { id: inp.dataset.alias, name: v || null }); inp.dataset.orig = v; gamesCache = null; toast(v ? `Renamed to “${v}”` : 'Alias removed'); } catch (e) { toast(e.message, true); }
  };
  $$('[data-alias]').forEach((inp) => {
    inp.addEventListener('blur', () => save(inp));
    inp.addEventListener('keydown', (e) => { if (e.key === 'Enter') inp.blur(); if (e.key === 'Escape') { inp.value = inp.dataset.orig; inp.blur(); } });
  });
  $$('[data-ignore]').forEach((c) => c.addEventListener('change', async () => {
    try { await post('/api/games/ignore', { id: c.dataset.ignore, ignore: c.checked }); c.closest('tr').classList.toggle('ignored', c.checked); gamesCache = null; toast(c.checked ? 'Hidden from stats' : 'Shown again'); } catch (e) { toast(e.message, true); c.checked = !c.checked; }
  }));
  $$('[data-merge]').forEach((s) => s.addEventListener('change', async () => {
    if (!s.value) return;
    const from = s.closest('tr').querySelector('[data-alias]').value;
    const into = s.options[s.selectedIndex].text;
    if (!confirm(`Merge “${from}” into “${into}”? Their playtime will be combined.`)) { s.value = ''; return; }
    try { await post('/api/games/merge', { from: s.dataset.merge, into: s.value }); gamesCache = null; toast('Merged'); render(); } catch (e) { toast(e.message, true); s.value = ''; }
  }));
  $('#media-refresh')?.addEventListener('click', async () => {
    try { await post('/api/media/refresh', {}); toast('Fetching artwork in the background…'); } catch (e) { toast(e.message, true); }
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
  return `<div class="page-head"><div><h1>Settings</h1><p class="sub">Saved to <code>${esc(s.config_path)}</code> as you change them. The daemon reloads on its next poll.</p></div>
      <span id="save-state" class="save-state">All changes saved</span></div>
    <div class="settings">
    <section class="card pad set-sec" id="set-ui"><h2>Interface</h2>
      ${sw('ui', 'experimental_ui', s.ui.experimental_ui, 'Experimental UI', 'The overhauled dashboard: Platforms in the sidebar, Top and Recent Games, session cards with dual-axis graphs. Off returns to the classic layout; every page works in both.')}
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
    </section>
    ${s.ui.poweruser ? `<section class="card pad set-sec pu-sec" id="set-power"><h2>${icon('bolt')} Poweruser tuning</h2>
      <p class="faint">Advanced knobs. Threshold limits elsewhere on this page are widened while Poweruser mode is on; log retention keeps its 24-hour floor.</p>
      ${numRow('ui', 'graph_points', s.ui.graph_points, 'Graph resolution', 'Most points drawn per performance graph. 0 draws every stored bucket (~5 s; 30 s after two hours).', 0, 20000, 'pts')}
      ${numRow('ui', 'top_games', s.ui.top_games, 'Top / Recent Games rows', 'Rows in the Overview lists.', 3, 50, '')}
      ${numRow('ui', 'sessions_page', s.ui.sessions_page, 'Sessions per page', 'Loaded at a time on the Sessions page.', 25, 1000, '')}
      ${sw('mangohud', 'roblox_fps_clamp', mh.roblox_fps_clamp, 'Clamp Roblox FPS to its frame cap', 'Sober logs contain unthrottled menu and loading bursts. On: averages are clamped to the detected cap. Off: every frame counts (applies to new sessions and re-ingested logs).')}
    </section>` : ''}
    <section class="card pad set-sec" id="set-general"><h2>General &amp; branding</h2>
      <label class="set-row"><span class="set-l"><b>Dashboard title</b><span class="faint">Shown in the sidebar and browser tab. Empty uses “pb-track”.</span></span>
        <span class="set-in"><input class="field" type="text" maxlength="60" data-set="general.title" value="${esc(s.general.title || '')}" placeholder="pb-track"></span></label>
      <div class="set-row"><span class="set-l"><b>Daemon</b><span class="faint" id="st-daemon">Checking…</span></span><span class="set-in" id="st-daemon-badge"></span></div>
      <div class="set-row"><span class="set-l"><b>systemd service</b><span class="faint" id="st-systemd">Checking…</span></span><span class="set-in" id="st-systemd-badge"></span></div>
      <div class="set-row"><span class="set-l"><b>Configuration</b><span class="faint">Download config.toml, or restore the defaults. Aliases, ignores, the timezone and theme are kept, and the old file is backed up.</span></span>
        <span class="set-in btns"><a class="btn" href="/api/settings/export">${icon('download')}Export</a><button class="btn danger" id="set-reset">Reset to defaults</button></span></div>
    </section>
    <section class="card pad set-sec" id="set-polling"><h2>Polling &amp; filtering</h2>
      <div class="set-row"><span class="set-l"><b>Poll interval</b><span class="faint">How often running games are checked and sampled. 1 s is a good balance.</span></span>
        <span class="set-in"><div class="seg" id="set-poll">${polls}</div></span></div>
      ${numRow('polling', 'hop_merge_secs', p.hop_merge_secs, 'Relaunch merge window', 'A game started again within this time continues the same session.', 0, 3600, 's')}
      ${numRow('polling', 'min_session_secs', p.min_session_secs, 'Minimum session length', 'Shorter sessions are dropped.', 0, 3600, 's')}
      ${numRow('polling', 'sample_secs', p.sample_secs, 'Timeline bucket', 'Seconds per point on the session chart.', 1, 60, 's')}
      ${numRow('polling', 'ingest_interval_secs', p.ingest_interval_secs, 'MangoHud ingestion interval', 'How often finished logs are read into the database.', 10, 3600, 's')}
      ${sw('polling', 'filter_loading', p.filter_loading, 'Filter loading screens & stalls', 'Leave out samples below the FPS floor or above the frame-time ceiling.')}
      ${numRow('polling', 'min_fps', p.min_fps, 'FPS floor', 'Samples below this count as loading.', 0, 60, 'fps')}
      ${numRow('polling', 'max_frametime_ms', p.max_frametime_ms, 'Frame-time ceiling', 'Longer frames count as a stall.', 50, 5000, 'ms')}
      ${numRow('polling', 'trim_secs', p.trim_secs, 'Trim session edges', 'Ignore the first and last seconds of each log (menus, shader compile).', 0, 120, 's')}
    </section>
    <section class="card pad set-sec" id="set-sources"><h2>Tracking sources</h2><p class="faint">Turned-off sources are not tracked. Their past sessions remain.</p>${sources}</section>
    <section class="card pad set-sec" id="set-servers"><h2>Servers &amp; matches</h2><p class="faint">Time on each multiplayer server is kept next to the game's own session, so it never counts twice.</p>
      ${sw('servers', 'track_servers', s.servers.track_servers, 'Track servers', 'Minecraft from logs/latest.log, Source games from console.log (-condebug), others from their connections.')}
      ${sw('servers', 'socket_detection', s.servers.socket_detection, 'Detect from network connections', 'For games without a log to read. Loopback, broadcast, DNS and HTTP(S) are ignored.')}
      ${numRow('servers', 'min_secs', s.servers.min_secs, 'Minimum connection time', 'A connection must stay up this long before it counts as a server.', 5, 600, 's')}
      ${sw('servers', 'resolve_names', s.servers.resolve_names, 'Look up server names', 'Reverse DNS, and Steam’s server query sent to the server you are on.')}
      ${s.servers.ignore.length ? `<div class="set-row"><span class="set-l"><b>Not tracked</b><span class="faint">${esc(s.servers.ignore.join(', '))} · turn back on from the game’s page</span></span></div>` : ''}
    </section>
    <section class="card pad set-sec" id="set-metrics"><h2>Telemetry &amp; metric visibility</h2>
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
          if (before.experimental_ui !== live.ui.experimental_ui || before.poweruser !== live.ui.poweruser) { swrCache.clear(); render({ soft: true }); }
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
};

// ---------- Experimental UI: game graph, Overview, platform tabs ----------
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

// Overview (Experimental): live card, KPIs, Top Games, Recent Games, habits.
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
      <span class="nm"><b>${esc(s.game)}</b><span class="sub faint">${s.open ? '<span class="live-badge"><span class="dot live"></span>LIVE</span> ' : ''}${esc(`${s.when_label} – ${s.open ? 'now' : s.end_clock}`)} · ${esc(dur(s.duration_secs))}${s.perf?.avg_fps != null && M('avg_fps') ? ` · ${fmtFps(s.perf.avg_fps)} FPS` : ''}</span></span>
      ${pill(s.session_launcher || s.launcher)}${icon('chev-r')}</a>`).join('')}</div>`;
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
  const kpi = (ic, k, v, sub, extra = '', tipText = '') => `<div class="kpi"${tipText ? ` data-tip="${esc(tipText)}"` : ''}><div class="k">${icon(ic)}${k}</div><div class="v">${v}</div>${extra}<div class="s">${sub}</div></div>`;
  const kpis = `<div class="kpis xkpis six">
    ${kpi('clock', 'Total playtime', hrsSplit(s.total_secs), `${hrs(tracked)} tracked · ${hrs(base)} baseline`,
      `<div class="split"><i style="width:${(tracked / total) * 100}%;background:var(--accent)"></i><i style="width:${(base / total) * 100}%;background:var(--raised-2)"></i></div>`,
      `<b>${hrs(tracked)}</b> tracked · <b>${hrs(base)}</b> historical baseline (time from before tracking began)`)}
    ${kpi('layers', 'Tracked live + logs', hrsSplit(tracked), `${hrs(s.live_secs)} live · ${hrs(s.backfill_secs)} from Sober logs`, '', 'Timestamped sessions: recorded live, or rebuilt from Sober logs. The baseline is not included.')}
    ${kpi('list', 'Sessions played', nf.format(s.sessions), `avg ${dur(s.avg_secs)} per session`)}
    ${kpi('trophy', 'Longest session', s.longest ? esc(dur(s.longest.secs)) : '—', s.longest ? `${esc(s.longest.game)}${lg ? ` · ${esc(LNAME[platformOf(lg)] || lg.launcher_label || '')}` : ''}` : 'no sessions yet', '', s.longest ? s.longest.date : '')}
    ${kpi('flame', 'Daily streak', `${s.streak_current}<small> day${s.streak_current === 1 ? '' : 's'}</small>`, `longest ${s.streak_longest} day${s.streak_longest === 1 ? '' : 's'}`)}
    ${kpi('clock', 'Today', hrsSplit(s.today_secs), `${hrs(s.week_secs)} this week`)}
  </div>`;
  const launcherOpts = ['', ...LORDER].map((l) => `<option value="${l}" ${l === lf ? 'selected' : ''}>${l ? LNAME[l] : 'All sources'}</option>`).join('');
  const peak = ins.peak_hour;
  return `
    <div class="page-head"><div><h1>Overview</h1><div class="sub">Everything you’ve played · times in ${esc(s.timezone)}</div></div></div>
    ${heroHTML()}
    ${kpis}
    <div class="grid-2 even section">
      <div class="card xcard-box"><div class="ch-head"><div><h3>Top Games</h3><div class="ch-sub">Live, logs and baseline combined</div></div>
        <select class="field sm" id="top-src" aria-label="Source">${srcOptions(prefs.get('topSrc', ''), plats)}</select></div><div id="top-body">${topGamesInner()}</div></div>
      <div class="card xcard-box"><div class="ch-head"><div><h3>Recent Games</h3><div class="ch-sub">Last session of each game</div></div>
        <select class="field sm" id="rec-src" aria-label="Source">${srcOptions(prefs.get('recSrc', ''), plats)}</select></div><div id="rec-body">${recentGamesInner()}</div></div>
    </div>
    <div class="section"><div class="section-head"><h2>Habits</h2>
      <div style="display:flex;gap:10px;align-items:center"><span class="hint">Timestamped sessions only, split at local midnight</span><select class="field" id="ins-launcher">${launcherOpts}</select></div></div>
      <div class="grid-2">
        <div class="card chart-card"><div class="ch-head"><div><h3>Time of day</h3><div class="ch-sub">${peak != null ? `Peak hour ${pad2(peak)}:00–${pad2((peak + 1) % 24)}:00` : 'No tracked sessions yet'}</div></div>
          ${ins.archetype ? `<span class="archetype">${icon('moon')}${esc(ins.archetype)}</span>` : ''}</div>${hoursChart(ins.hours, peak)}</div>
        <div class="card chart-card"><div class="ch-head"><div><h3>Day of week</h3><div class="ch-sub">Total hours per weekday</div></div></div>${dowChart(ins.dow)}</div>
      </div>
      <div class="card chart-card" style="margin-top:12px" id="stack-card">${stackCardInner(ins)}</div>
      <div class="card chart-card" style="margin-top:12px"><div class="ch-head"><div><h3>Activity</h3><div class="ch-sub">Daily playtime over the past year</div></div></div>${heatmap(ins.heatmap)}</div>
    </div>`;
}

const afterOverviewClassic = afterRender[''];
afterRender[''] = (arg) => {
  afterOverviewClassic?.(arg);
  if (!XUI()) return;
  $('#top-src')?.addEventListener('change', (e) => { prefs.set('topSrc', e.target.value); $('#top-body').innerHTML = topGamesInner(); });
  $('#rec-src')?.addEventListener('change', (e) => { prefs.set('recSrc', e.target.value); $('#rec-body').innerHTML = recentGamesInner(); });
};

// Platform tabs (#/platform/<id>): Minecraft, Roblox, Steam, Epic, …
let platData = null;
const KIND_LABEL = { server: 'Server', world: 'Singleplayer', realm: 'Realm' };
const KIND_ICON = { server: 'globe', world: 'map', realm: 'cloud' };
const CONTENT_LABEL = { mod: 'Mod', resourcepack: 'Resource Pack', shader: 'Shader' };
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
  return `<div class="lchips">${p.launchers.map((l) => `<div class="lchip">${pill(l.launcher)}<span>${hrs(l.secs)} <span class="faint">(${(l.share * 100).toFixed(1)}%)</span></span></div>`).join('')}</div>`;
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
        ${platKpi(`${icon('clock')}Total Minecraft playtime`, hrsSplit(p.total_secs), `${nf.format(p.sessions)} session${p.sessions === 1 ? '' : 's'}${p.sessions ? ` · ${dur(p.avg_secs)} avg session` : ''}`)}
        <div class="kpi wide2"><div class="k">${icon('layers')}Launchers combined</div>${launcherChips(p)}${p.instances?.length ? `<div class="s">${p.instances.length} instance${p.instances.length === 1 ? '' : 's'}: ${esc(p.instances.map((x) => x.name).slice(0, 4).join(', '))}${p.instances.length > 4 ? '…' : ''}</div>` : ''}</div>
        ${platKpi(`${icon('globe')}Servers &amp; worlds visited`, nf.format(p.places.length), placeSub)}
        ${M('avg_fps') ? fpsKpi(p, esc(p.edition)) : ''}
      </div>
      <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Servers, Singleplayer Worlds &amp; Realms</h3><div class="ch-sub">Server descriptions are the server’s own MOTD${p.places.some((x) => x.kind === 'server' && !x.motd) ? ' (looked up while you play, when “Look up server names” is on)' : ''}</div></div>
        <select class="field sm" id="place-type">${types.map(([v, l]) => `<option value="${v}" ${v === prefs.get('placeType', '') ? 'selected' : ''}>${l}</option>`).join('')}</select></div>
        <div id="place-body">${placeRows()}</div></div></div>
      ${p.content.length ? `<div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Top Mods &amp; Resource Packs</h3><div class="ch-sub">Read from the instance folder while Minecraft runs · ${nf.format(p.content_sessions)} session${p.content_sessions === 1 ? '' : 's'} recorded</div></div>
        <select class="field sm" id="content-type">${ctypes.map(([v, l]) => `<option value="${v}" ${v === prefs.get('contentType', '') ? 'selected' : ''}>${l}</option>`).join('')}</select></div>
        <div id="content-body">${contentRows()}</div></div></div>` : ''}
      ${recent}`;
  }
  if (id === 'roblox') {
    const exp = p.games.length;
    return `${head('Roblox', `Every experience with its own time · live, Sober logs and historical baseline · ${tz}`)}
      <div class="kpis xkpis">
        ${platKpi(`${icon('clock')}Total Roblox playtime`, hrsSplit(p.total_secs), `${hrs(p.tracked_secs)} tracked · ${hrs(p.baseline_secs)} baseline`)}
        ${platKpi(`${icon('layers')}Experiences`, nf.format(exp), p.games[0] ? `most played: ${esc(p.games[0].name)}` : 'none yet')}
        ${platKpi(`${icon('list')}Sessions`, nf.format(p.sessions), p.sessions ? `${dur(p.avg_secs)} avg · longest ${dur(p.longest_secs)}` : 'no timestamped sessions')}
        ${M('avg_fps') ? fpsKpi(p, 'capped FPS') : ''}
      </div>
      <div class="section"><div class="card xcard-box"><div class="ch-head"><div><h3>Experiences</h3><div class="ch-sub">Time per experience; several places of one game count together</div></div>
        <input class="field sm" id="plat-q" placeholder="Filter experiences…" value="${esc(prefs.get('platQ', ''))}"></div>
        <div id="plat-games">${gamesTable(p)}</div></div></div>
      ${recent}`;
  }
  return `${head(p.label, `${nf.format(p.games.length)} game${p.games.length === 1 ? '' : 's'} · ${tz}`)}
    <div class="kpis xkpis">
      ${platKpi(`${icon('clock')}Total ${esc(p.label)} playtime`, hrsSplit(p.total_secs), p.baseline_secs ? `${hrs(p.tracked_secs)} tracked · ${hrs(p.baseline_secs)} baseline` : `${nf.format(p.sessions)} sessions`)}
      ${platKpi(`${icon('grid')}Games`, nf.format(p.games.length), p.games[0] ? `most played: ${esc(p.games[0].name)}` : (id === 'steam' ? 'Steam tracking may be off in Settings → Tracking sources' : 'nothing played here yet'))}
      ${platKpi(`${icon('list')}Sessions`, nf.format(p.sessions), p.sessions ? `${dur(p.avg_secs)} avg · last ${esc(p.last_played_label || '')}` : 'no sessions yet')}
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
  const b = c.querySelector('[data-perf]');
  if (b) togglePerf(c, b.dataset.perf, b);
});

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
    { t: 'Sessions', i: 'clock', go: '#/sessions' }, { t: 'Manage', i: 'sliders', go: '#/manage' }, { t: 'Settings', i: 'gear', go: '#/settings' },
    ...(XUI() ? (platforms || []).filter((p) => p.has_data || PLAT_ALWAYS.includes(p.id)).map((p) => ({ t: `${p.label} platform`, i: PICON[p.id] || 'p-box', x: p.total_secs ? hrs(p.total_secs) : '', go: `#/platform/${p.id}` })) : []),
  ].map((v) => ({ ...v, grp: 'Views', s: score(v.t, q) }));
  const gs = games.filter((g) => g.kind !== 'rollup').map((g) => ({ t: g.name, img: g.icon, x: hrs(g.total_secs), go: gameHref(g.id), grp: 'Games', s: score(g.name, q) }));
  const links = games.filter((g) => g.roblox_url && g.kind === 'roblox').map((g) => ({ t: `Open ${g.name} on Roblox`, i: 'ext', url: g.roblox_url, grp: 'Roblox pages', s: q ? score(g.name, q) * 0.9 : 0 }));
  const acts = [
    { t: 'Export sessions as CSV', i: 'download', url: '/api/export.csv', same: true },
    { t: 'Export everything as JSON', i: 'download', url: '/api/export.json', same: true },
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
// The first live poll says which layout to draw (Experimental or classic).
pollLive().finally(() => {
  setInterval(pollLive, 1000);
  setInterval(tickTimers, 250);
  render();
});
