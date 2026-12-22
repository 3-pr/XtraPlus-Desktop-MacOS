'use strict';

const {
  app,
  BrowserWindow,
  ipcMain,
  protocol,
  session,
  screen,
  shell,
  clipboard,
  Menu,
  Tray,
  net,
  nativeImage,
  nativeTheme,
  Notification,
  powerSaveBlocker,
} = require('electron');
const path = require('path');
const fs = require('fs');
const os = require('os');
const http = require('http');
const https = require('https');
const crypto = require('crypto');
const { spawn } = require('child_process');
const { pathToFileURL } = require('url');

// ---------------------------------------------------------------------------
// Chromium / GPU / HEVC / Audio / Playback switches (MUST run before app.whenReady)
// ---------------------------------------------------------------------------
function getCompatRenderFlagPath() {
  try {
    return path.join(app.getPath('userData'), 'compat-render.json');
  } catch (_) {
    return '';
  }
}

function normalizeCompatRenderMode(mode, legacyBool = false) {
  const m = String(mode || '').trim().toLowerCase();
  if (m === 'no_overlays' || m === 'opengl' || m === 'off') return m;
  return legacyBool ? 'no_overlays' : 'off';
}

function readCompatVideoRenderMode() {
  try {
    const p = getCompatRenderFlagPath();
    if (!p || !fs.existsSync(p)) return 'off';
    const raw = JSON.parse(fs.readFileSync(p, 'utf8'));
    if (!raw || typeof raw !== 'object') return 'off';
    return normalizeCompatRenderMode(raw.compat_video_render_mode, Boolean(raw.compat_video_render));
  } catch (_) {
    return 'off';
  }
}

function writeCompatVideoRenderMode(mode) {
  if (SMOKE_TEST) return;
  try {
    const p = getCompatRenderFlagPath();
    if (!p) return;
    const norm = normalizeCompatRenderMode(mode, false);
    fs.mkdirSync(path.dirname(p), { recursive: true });
    fs.writeFileSync(
      p,
      JSON.stringify({ compat_video_render_mode: norm, compat_video_render: norm !== 'off' }),
      'utf8'
    );
  } catch (_) {}
}

const COMPAT_VIDEO_RENDER_MODE = process.argv.includes('--smoke-test') ? 'off' : readCompatVideoRenderMode();

app.commandLine.appendSwitch('enable-features', 'PlatformHEVCDecoderSupport');
app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');
app.commandLine.appendSwitch(
  'disable-features',
  COMPAT_VIDEO_RENDER_MODE !== 'off'
    ? 'CalculateNativeWinOcclusion,DirectCompositionVideoOverlays'
    : 'CalculateNativeWinOcclusion'
);
if (COMPAT_VIDEO_RENDER_MODE === 'no_overlays') {
  // Disables ONLY hardware MPO video overlays while keeping DirectComposition window management intact (zero Windows 11 Alt+Tab ghost windows!)
  app.commandLine.appendSwitch('disable-direct-composition-video-overlays');
} else if (COMPAT_VIDEO_RENDER_MODE === 'opengl') {
  app.commandLine.appendSwitch('use-angle', 'gl');
  app.commandLine.appendSwitch('disable-direct-composition-video-overlays');
}
app.commandLine.appendSwitch('disable-renderer-backgrounding');
app.commandLine.appendSwitch('disable-background-timer-throttling');
app.commandLine.appendSwitch('enable-accelerated-video-decode');

// Register secure custom origin `xtra://app/...` so localStorage, WebAudio,
// MediaSource, and hls.js Blob Workers work identically to Tauri's http://tauri.localhost
protocol.registerSchemesAsPrivileged([
  {
    scheme: 'xtra',
    privileges: {
      standard: true,
      secure: true,
      supportFetchAPI: true,
      corsEnabled: true,
      stream: true,
    },
  },
]);

// ---------------------------------------------------------------------------
// Paths & Single-instance lock
// ---------------------------------------------------------------------------
const ROOT_DIR = path.resolve(__dirname, '..');
const UI_DIR = path.join(ROOT_DIR, 'ui');
const ICON_PATH = path.join(__dirname, 'icons', process.platform === 'win32' ? 'icon.ico' : 'icon.png');
const BACKEND_BIN = process.platform === 'win32' ? 'xtra-backend.exe' : 'xtra-backend';
const SMOKE_TEST = process.argv.includes('--smoke-test');

const gotLock = SMOKE_TEST ? true : app.requestSingleInstanceLock();
if (!gotLock) {
  app.quit();
}
if (process.platform === 'win32' && typeof app.setAppUserModelId === 'function') {
  try { app.setAppUserModelId('com.xtraplus.desktop.electron'); } catch (_) {}
}

// ---------------------------------------------------------------------------
// Runtime state
// ---------------------------------------------------------------------------
let mainWindow = null;
let pipWindow = null;
let loginWindow = null;
let activateWindow = null;
let tray = null;
let powerSaveId = null;
let minimizeToTray = false;
let quittingApp = false;
let trayLabels = { open: 'Open XtraPlus Desktop', quit: 'Quit' };
let contextMenuLabels = {
  cut: 'Cut',
  copy: 'Copy',
  paste: 'Paste',
  selectAll: 'Select All',
  addToDict: 'Add to dictionary',
  noSuggestions: 'No suggestions',
};
let spellcheckEnabled = true;
let spellcheckAppLang = '';
let windowTitles = { login: 'Twitch Sign In', code: 'Twitch Code' };
let windowStateSaveTimer = null;

function resolveSpellCheckerLang(code, available) {
  if (!code || !Array.isArray(available) || !available.length) return null;
  const clean = String(code).trim().replace(/_/g, '-');
  if (!clean) return null;
  const low = clean.toLowerCase();
  const exact = available.find((a) => a.toLowerCase() === low);
  if (exact) return exact;
  if (low === 'en') {
    return available.find((a) => a === 'en-US') || available.find((a) => a.toLowerCase().startsWith('en-')) || null;
  }
  if (low === 'pt') {
    return available.find((a) => a === 'pt-BR') || available.find((a) => a.toLowerCase().startsWith('pt')) || null;
  }
  const base = low.split('-')[0];
  const baseExact = available.find((a) => a.toLowerCase() === base);
  if (baseExact) return baseExact;
  return available.find((a) => a.toLowerCase().startsWith(`${base}-`)) || null;
}

function applySpellCheckerSettings(appLang, enabled) {
  if (typeof enabled === 'boolean') spellcheckEnabled = enabled;
  if (typeof appLang === 'string' && appLang.trim()) spellcheckAppLang = appLang.trim();
  const sess = session.defaultSession;
  if (!sess) return;
  try {
    if (typeof sess.setSpellCheckerEnabled === 'function') {
      sess.setSpellCheckerEnabled(spellcheckEnabled);
    }
    if (!spellcheckEnabled || typeof sess.setSpellCheckerLanguages !== 'function') return;
    const available = Array.isArray(sess.availableSpellCheckerLanguages)
      ? sess.availableSpellCheckerLanguages
      : [];
    if (!available.length) return;
    const wanted = [];
    const pushIfValid = (raw) => {
      const m = resolveSpellCheckerLang(raw, available);
      if (m && !wanted.includes(m)) wanted.push(m);
    };
    pushIfValid(spellcheckAppLang);
    try { pushIfValid(app.getLocale()); } catch (_) {}
    pushIfValid('en-US');
    if (wanted.length) {
      sess.setSpellCheckerLanguages(wanted.slice(0, 3));
    }
  } catch (err) {
    console.error('[electron] spellcheck config failed:', err?.message || err);
  }
}

function attachInputContextMenuForWebContents(wc, hostWin) {
  if (!wc || wc.isDestroyed()) return;
  wc.on('context-menu', (_ev, params) => {
    if (!hostWin || hostWin.isDestroyed()) return;
    const isEditable = Boolean(params?.isEditable);
    const hasSelection = Boolean(String(params?.selectionText || '').trim());
    if (!isEditable && !hasSelection) return;
    const flags = params.editFlags || {};
    const tpl = [];
    if (isEditable) {
      const misspelled = String(params?.misspelledWord || '').trim();
      const suggestions = Array.isArray(params?.dictionarySuggestions)
        ? params.dictionarySuggestions.slice(0, 6)
        : [];
      if (spellcheckEnabled && misspelled) {
        if (suggestions.length > 0) {
          for (const word of suggestions) {
            tpl.push({
              label: word,
              click: () => {
                try { wc.replaceMisspelling(word); } catch (_) {}
              },
            });
          }
        } else {
          tpl.push({ label: contextMenuLabels.noSuggestions, enabled: false });
        }
        tpl.push({ type: 'separator' });
        tpl.push({
          label: contextMenuLabels.addToDict,
          click: () => {
            try { wc.session.addWordToSpellCheckerDictionary(misspelled); } catch (_) {}
          },
        });
        tpl.push({ type: 'separator' });
      }
      tpl.push({ role: 'cut', label: contextMenuLabels.cut, enabled: Boolean(flags.canCut) });
      tpl.push({ role: 'copy', label: contextMenuLabels.copy, enabled: Boolean(flags.canCopy) });
      tpl.push({ role: 'paste', label: contextMenuLabels.paste, enabled: Boolean(flags.canPaste) });
      tpl.push({ type: 'separator' });
      tpl.push({ role: 'selectAll', label: contextMenuLabels.selectAll, enabled: Boolean(flags.canSelectAll) });
    } else if (hasSelection) {
      tpl.push({ role: 'copy', label: contextMenuLabels.copy, enabled: true });
    }
    if (tpl.length) {
      try {
        Menu.buildFromTemplate(tpl).popup({ window: hostWin });
      } catch (_) {}
    }
  });
}

function attachInputContextMenu(win) {
  if (!win || win.isDestroyed()) return;
  attachInputContextMenuForWebContents(win.webContents, win);
}

// ---------------------------------------------------------------------------
// UI zoom: Ctrl + = / Ctrl + - / Ctrl + 0 and Ctrl + mouse wheel
// ---------------------------------------------------------------------------
// Menu.setApplicationMenu(null) removes Electron's default View menu, and with
// it the built-in zoom accelerators. Electron also never applies Ctrl + wheel
// zoom by itself (it only emits 'zoom-changed'), so both are wired up here.
// Every app window is served from xtra://app, and Chromium shares zoom per
// origin, so one level applies to the main window and stream popouts alike.
const UI_ZOOM_STEPS = [0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2];
const UI_ZOOM_WHEEL_THROTTLE_MS = 60;
let uiZoomFactor = null;
let uiZoomLastWheelAt = 0;

function getUiZoomPath() {
  return path.join(app.getPath('userData'), 'ui-zoom.json');
}

function getUiZoomFactor() {
  if (uiZoomFactor != null) return uiZoomFactor;
  uiZoomFactor = 1;
  if (SMOKE_TEST) return uiZoomFactor;
  try {
    const raw = JSON.parse(fs.readFileSync(getUiZoomPath(), 'utf8'));
    const f = Number(raw && raw.zoom_factor);
    if (UI_ZOOM_STEPS.includes(f)) uiZoomFactor = f;
  } catch (_) {}
  return uiZoomFactor;
}

function setUiZoomFactor(factor, wc) {
  uiZoomFactor = factor;
  try {
    if (wc && !wc.isDestroyed()) wc.setZoomFactor(factor);
  } catch (_) {}
  if (SMOKE_TEST) return;
  try {
    fs.writeFileSync(getUiZoomPath(), JSON.stringify({ zoom_factor: factor }), 'utf8');
  } catch (_) {}
}

function stepUiZoom(dir, wc) {
  const cur = getUiZoomFactor();
  if (dir === 0) {
    setUiZoomFactor(1, wc);
    emitToWebContents(wc, 'ui-zoom-changed', { factor: 1, percent: 100 });
    return;
  }
  let idx = UI_ZOOM_STEPS.findIndex((f) => f >= cur - 0.001);
  if (idx < 0) idx = UI_ZOOM_STEPS.length - 1;
  const next = UI_ZOOM_STEPS[Math.max(0, Math.min(UI_ZOOM_STEPS.length - 1, idx + dir))];
  if (next !== cur) {
    setUiZoomFactor(next, wc);
    emitToWebContents(wc, 'ui-zoom-changed', { factor: next, percent: Math.round(next * 100) });
  }
}

function attachUiZoom(win) {
  if (!win || win.isDestroyed()) return;
  const wc = win.webContents;

  wc.on('did-finish-load', () => {
    try {
      wc.setZoomFactor(getUiZoomFactor());
    } catch (_) {}
  });

  wc.on('before-input-event', (event, input) => {
    if (input.type !== 'keyDown' || !(input.control || input.meta) || input.alt) return;
    let dir = null;
    if (input.key === '=' || input.key === '+' || input.code === 'NumpadAdd') dir = 1;
    else if (input.key === '-' || input.key === '_' || input.code === 'NumpadSubtract') dir = -1;
    else if (input.key === '0' || input.code === 'Digit0' || input.code === 'Numpad0') dir = 0;
    if (dir === null) return;
    event.preventDefault();
    stepUiZoom(dir, wc);
  });

  // Fired for Ctrl + wheel only when the page didn't consume the wheel event,
  // so the video loupe / wheel-volume handlers keep working over the player.
  wc.on('zoom-changed', (_event, direction) => {
    const now = Date.now();
    if (now - uiZoomLastWheelAt < UI_ZOOM_WHEEL_THROTTLE_MS) return;
    uiZoomLastWheelAt = now;
    stepUiZoom(direction === 'in' ? 1 : -1, wc);
  });
}

let pipSession = null;
let pipResizeSession = null;
let lastPipBounds = null;
let lastPipAspectRatio = 16 / 9;
let lastNormalMainBounds = null;
let pendingPipOpen = null;
let autoPipBlurTimer = null;
let autoPipMinimizeTimer = null;
const popoutWindows = new Map();
const popoutIconCache = new Map(); // avatarUrl -> { image, icoPath }
let popoutSeq = 1;

function buildCircularIconBuffers(rawBuf) {
  try {
    const src = nativeImage.createFromBuffer(rawBuf);
    if (!src || src.isEmpty()) return null;
    const size = 64;
    const resized = src.resize({ width: size, height: size, quality: 'best' });
    const bmp = Buffer.from(resized.toBitmap());
    if (bmp.length !== size * size * 4) return null;

    const c = (size - 1) / 2; // 31.5
    const r = size / 2 - 1.5; // 30.5
    for (let y = 0; y < size; y++) {
      const dy = y - c;
      for (let x = 0; x < size; x++) {
        const dx = x - c;
        const d = Math.hypot(dx, dy);
        const idx = (y * size + x) * 4;
        if (d >= r + 0.7) {
          bmp[idx] = 0;
          bmp[idx + 1] = 0;
          bmp[idx + 2] = 0;
          bmp[idx + 3] = 0;
        } else if (d > r - 0.7) {
          const cov = Math.max(0, Math.min(1, (r + 0.7 - d) / 1.4));
          bmp[idx] = Math.round(bmp[idx] * cov);
          bmp[idx + 1] = Math.round(bmp[idx + 1] * cov);
          bmp[idx + 2] = Math.round(bmp[idx + 2] * cov);
          bmp[idx + 3] = Math.round(bmp[idx + 3] * cov);
        }
      }
    }
    const image = nativeImage.createFromBitmap(bmp, { width: size, height: size });
    const pngBuf = image.toPNG();
    if (!pngBuf || pngBuf.length < 16) return null;

    // Standard Windows ICO wrapper embedding 64x64 RGBA PNG directly
    const icoBuf = Buffer.alloc(22 + pngBuf.length);
    icoBuf.writeUInt16LE(0, 0);
    icoBuf.writeUInt16LE(1, 2);
    icoBuf.writeUInt16LE(1, 4);
    icoBuf[6] = size;
    icoBuf[7] = size;
    icoBuf[8] = 0;
    icoBuf[9] = 0;
    icoBuf.writeUInt16LE(1, 10);
    icoBuf.writeUInt16LE(32, 12);
    icoBuf.writeUInt32LE(pngBuf.length, 14);
    icoBuf.writeUInt32LE(22, 18);
    pngBuf.copy(icoBuf, 22);
    return { image, icoBuf };
  } catch (_) {
    return null;
  }
}

function isAllowedTwitchAvatarUrl(rawUrl) {
  try {
    const u = new URL(String(rawUrl || '').trim());
    if (u.protocol !== 'https:') return false;
    const h = u.hostname.toLowerCase();
    return h === 'jtvnw.net' || h.endsWith('.jtvnw.net');
  } catch (_) {
    return false;
  }
}

async function applyPopoutStreamerIcon(win, login, channelName, avatarUrl) {
  if (!win || win.isDestroyed()) return;
  const url = String(avatarUrl || '').trim();
  if (!url || !isAllowedTwitchAvatarUrl(url)) return;
  const safeLogin = String(login || 'stream')
    .toLowerCase()
    .replace(/[^a-z0-9_-]/g, '_');
  const appId = `com.xtraplus.desktop.popout.${safeLogin}`;
  const displayName = `${channelName || login} — XtraPlus Desktop`;

  try {
    let cached = popoutIconCache.get(url);
    if (!cached || !fs.existsSync(cached.icoPath)) {
      const resp = await net.fetch(url, { signal: AbortSignal.timeout(5000) });
      if (!resp.ok) return;
      const arrBuf = await resp.arrayBuffer();
      const built = buildCircularIconBuffers(Buffer.from(arrBuf));
      if (!built) return;
      const dir = path.join(os.tmpdir(), 'xtraplus-popout-icons');
      fs.mkdirSync(dir, { recursive: true });
      const hash8 = crypto.createHash('sha1').update(url).digest('hex').slice(0, 8);
      const icoPath = path.join(dir, `${safeLogin}_${hash8}.ico`);
      fs.writeFileSync(icoPath, built.icoBuf);
      cached = { image: built.image, icoPath };
      if (popoutIconCache.size >= 40) {
        const oldestKey = popoutIconCache.keys().next().value;
        if (oldestKey) popoutIconCache.delete(oldestKey);
      }
      popoutIconCache.set(url, cached);
    }
    if (win.isDestroyed()) return;
    win.setIcon(cached.image);
    if (process.platform === 'win32' && typeof win.setAppDetails === 'function') {
      win.setAppDetails({
        appId,
        appIconPath: cached.icoPath,
        appIconIndex: 0,
        relaunchDisplayName: displayName,
      });
    }
  } catch (_) {}
}

let backendProc = null;
let backendPort = 0;
let backendToken = crypto.randomBytes(24).toString('hex');
let eventsReq = null;
let shuttingDown = false;
let activeUpdateDownload = null;
let lastVerifiedRelease = null;
let stagedUpdate = null; // { version, installerPath, sha256 }
let stagedUpdateApplied = false;
let isPortableApp = fs.existsSync(path.join(path.dirname(process.execPath), 'portable.txt'));
const backendHttpAgent = new http.Agent({ keepAlive: true, maxSockets: 16 });

const GITHUB_REPO = 'razeNFR/XtraPlus-Desktop';
const GITHUB_LATEST_RELEASE_URL = `https://api.github.com/repos/${GITHUB_REPO}/releases/latest`;
const GITHUB_RELEASES_PAGE = `https://github.com/${GITHUB_REPO}/releases`;
const ALLOWED_UPDATE_DOWNLOAD_HOSTS = new Set([
  'github.com',
  'objects.githubusercontent.com',
  'release-assets.githubusercontent.com',
  'github-releases.githubusercontent.com',
]);

function resolveBackendBinary() {
  if (app.isPackaged) {
    return path.join(process.resourcesPath, 'bin', BACKEND_BIN);
  }
  const candidates = [
    path.join(ROOT_DIR, 'target', 'release', BACKEND_BIN),
    path.join(ROOT_DIR, 'target', 'aarch64-apple-darwin', 'release', BACKEND_BIN),
    path.join(ROOT_DIR, 'target', 'x86_64-apple-darwin', 'release', BACKEND_BIN),
    path.join(ROOT_DIR, 'target', 'debug', BACKEND_BIN),
  ];
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  return candidates[0];
}

function getCleanChromeUserAgent(win) {
  const raw = win ? win.webContents.getUserAgent() : app.userAgentFallback || '';
  return raw
    .replace(/\s*Electron\/[^\s]+/g, '')
    .replace(/\s*xtraplus-desktop-electron\/[^\s]+/gi, '')
    .replace(/\s*XtraPlus\s*Desktop[^/\s]*\/[^\s]+/gi, '');
}

// ---------------------------------------------------------------------------
// Rust sidecar (`xtra-backend.exe`) lifecycle + HTTP/NDJSON bridge
// ---------------------------------------------------------------------------
function startBackend() {
  return new Promise((resolve, reject) => {
    const binPath = resolveBackendBinary();
    if (!fs.existsSync(binPath)) {
      return reject(new Error(`Backend Rust introuvable : ${binPath}`));
    }

    const child = spawn(
      binPath,
      ['--parent-pid', String(process.pid), '--host-exe', path.basename(process.execPath)],
      {
        env: {
          ...process.env,
          XTRA_BACKEND_TOKEN: backendToken,
        },
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      }
    );
    backendProc = child;

    let settled = false;
    let stdoutBuf = '';

    const timeout = setTimeout(() => {
      if (!settled) {
        settled = true;
        reject(new Error(`Timed out while starting ${BACKEND_BIN}`));
      }
    }, 15000);

    child.stdout.setEncoding('utf8');
    child.stdout.on('data', (chunk) => {
      stdoutBuf += chunk;
      let idx;
      while ((idx = stdoutBuf.indexOf('\n')) !== -1) {
        const line = stdoutBuf.slice(0, idx).trim();
        stdoutBuf = stdoutBuf.slice(idx + 1);
        if (!line) continue;
        try {
          const msg = JSON.parse(line);
          if (msg && msg.ready && msg.port) {
            backendPort = Number(msg.port);
            if (!settled) {
              settled = true;
              clearTimeout(timeout);
              resolve(msg);
            }
          }
        } catch (_) {
          // Non-JSON log line
        }
      }
    });

    child.stderr.setEncoding('utf8');
    child.stderr.on('data', (chunk) => {
      if (!app.isPackaged) {
        process.stderr.write(`[xtra-backend] ${chunk}`);
      }
    });

    child.on('error', (err) => {
      if (!settled) {
        settled = true;
        clearTimeout(timeout);
        reject(err);
      }
    });

    child.on('exit', (code) => {
      backendProc = null;
      if (!settled) {
        settled = true;
        clearTimeout(timeout);
        reject(new Error(`${BACKEND_BIN} exited prematurely (code ${code})`));
      } else if (!shuttingDown) {
        console.error(`[electron] xtra-backend exited unexpectedly (code ${code})`);
      }
    });
  });
}

function stopBackend() {
  shuttingDown = true;
  if (eventsReq) {
    try { eventsReq.destroy(); } catch (_) {}
    eventsReq = null;
  }
  try { backendHttpAgent.destroy(); } catch (_) {}
  if (backendProc && !backendProc.killed) {
    try { backendProc.kill(); } catch (_) {}
    backendProc = null;
  }
}

function callRustRpc(cmd, args = {}) {
  return new Promise((resolve, reject) => {
    if (!backendPort) {
      return reject(new Error('Rust backend not started'));
    }
    const payload = Buffer.from(JSON.stringify(args || {}), 'utf8');
    const req = http.request(
      {
        hostname: '127.0.0.1',
        port: backendPort,
        path: `/rpc/${encodeURIComponent(cmd)}`,
        method: 'POST',
        agent: backendHttpAgent,
        headers: {
          'Content-Type': 'application/json',
          'Content-Length': payload.length,
          'X-Xtra-Token': backendToken,
        },
      },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const raw = Buffer.concat(chunks).toString('utf8');
          if (!raw) return resolve(null);
          try {
            const parsed = JSON.parse(raw);
            if (parsed && parsed.ok === true) {
              return resolve(parsed.data);
            }
            return reject(new Error(parsed?.error || `RPC error (${res.statusCode})`));
          } catch (e) {
            return reject(new Error(`Invalid RPC response for ${cmd}: ${e.message}`));
          }
        });
      }
    );
    req.on('error', (err) => reject(err));
    req.write(payload);
    req.end();
  });
}

function emitToWebContents(wc, event, payload) {
  if (wc && !wc.isDestroyed()) {
    wc.send('xtra:event', { event, payload });
  }
}

function emitToWindow(win, event, payload) {
  if (win && !win.isDestroyed() && win.webContents && !win.webContents.isDestroyed()) {
    win.webContents.send('xtra:event', { event, payload });
  }
}

function emitToAll(event, payload) {
  emitToWindow(mainWindow, event, payload);
  emitToWindow(pipWindow, event, payload);
}

function connectBackendEvents() {
  if (!backendPort || shuttingDown) return;
  const req = http.get(
    {
      hostname: '127.0.0.1',
      port: backendPort,
      path: `/events?token=${encodeURIComponent(backendToken)}`,
      headers: { 'X-Xtra-Token': backendToken },
    },
    (res) => {
      let buf = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => {
        buf += chunk;
        let idx;
        while ((idx = buf.indexOf('\n')) !== -1) {
          const line = buf.slice(0, idx).trim();
          buf = buf.slice(idx + 1);
          if (!line) continue;
          try {
            const ev = JSON.parse(line);
            if (!ev || !ev.event) continue;
            if (ev.event === 'close-activate-window') {
              if (activateWindow && !activateWindow.isDestroyed()) {
                activateWindow.close();
              }
              continue;
            }
            if (ev.target && ev.target.startsWith('popout:')) {
              const pid = ev.target.slice('popout:'.length);
              const entry = popoutWindows.get(pid);
              if (entry && !entry.win.isDestroyed()) {
                emitToWindow(entry.win, ev.event, ev.payload);
              } else if (pid.startsWith('tab-')) {
                emitToWindow(mainWindow, 'tab-chat-event', {
                  sessionId: pid,
                  event: ev.event,
                  payload: ev.payload,
                });
              }
            } else if (ev.target === 'main') emitToWindow(mainWindow, ev.event, ev.payload);
            else if (ev.target === 'pip') emitToWindow(pipWindow, ev.event, ev.payload);
            else emitToAll(ev.event, ev.payload);
          } catch (_) {}
        }
      });
      res.on('end', () => {
        if (!shuttingDown) {
          setTimeout(connectBackendEvents, 1000);
        }
      });
    }
  );
  req.on('error', () => {
    if (!shuttingDown) {
      setTimeout(connectBackendEvents, 1000);
    }
  });
  eventsReq = req;
}

// ---------------------------------------------------------------------------
// Window State Persistence, Power Save Blocker & Windows System Tray
// ---------------------------------------------------------------------------
function getWindowStatePath() {
  return path.join(app.getPath('userData'), 'window-state.json');
}

function isBoundsVisibleOnAnyDisplay(bounds) {
  try {
    const displays = screen.getAllDisplays();
    return displays.some((d) => {
      const wa = d.workArea;
      const overlapX = Math.min(bounds.x + bounds.width, wa.x + wa.width) - Math.max(bounds.x, wa.x);
      const overlapY = Math.min(bounds.y + bounds.height, wa.y + wa.height) - Math.max(bounds.y, wa.y);
      return overlapX >= 100 && overlapY >= 60;
    });
  } catch (_) {
    return false;
  }
}

function loadWindowState() {
  try {
    const raw = fs.readFileSync(getWindowStatePath(), 'utf8');
    const st = JSON.parse(raw);
    if (!st || typeof st !== 'object') return null;
    const width = Math.max(1024, Math.min(7680, Math.round(Number(st.width) || 1440)));
    const height = Math.max(680, Math.min(4320, Math.round(Number(st.height) || 900)));
    const maximized = Boolean(st.maximized);
    if (Number.isFinite(Number(st.x)) && Number.isFinite(Number(st.y))) {
      const b = { x: Math.round(Number(st.x)), y: Math.round(Number(st.y)), width, height };
      if (isBoundsVisibleOnAnyDisplay(b)) {
        return { ...b, maximized };
      }
    }
    return { width, height, maximized };
  } catch (_) {
    return null;
  }
}

function saveWindowStateNow(win) {
  if (!win || win.isDestroyed() || SMOKE_TEST) return;
  if (win.isFullScreen()) return;
  try {
    const normal = typeof win.getNormalBounds === 'function' ? win.getNormalBounds() : win.getBounds();
    const state = {
      x: Math.round(normal.x),
      y: Math.round(normal.y),
      width: Math.max(1024, Math.round(normal.width)),
      height: Math.max(680, Math.round(normal.height)),
      maximized: win.isMaximized(),
    };
    fs.writeFileSync(getWindowStatePath(), JSON.stringify(state), 'utf8');
  } catch (_) {}
}

function scheduleSaveWindowState(win) {
  if (windowStateSaveTimer) clearTimeout(windowStateSaveTimer);
  windowStateSaveTimer = setTimeout(() => {
    windowStateSaveTimer = null;
    saveWindowStateNow(win);
  }, 250);
}

function setPowerSaveBlock(active) {
  if (SMOKE_TEST) return false;
  const want = Boolean(active);
  if (want) {
    if (powerSaveId === null || !powerSaveBlocker.isStarted(powerSaveId)) {
      powerSaveId = powerSaveBlocker.start('prevent-display-sleep');
    }
    return true;
  }
  if (powerSaveId !== null) {
    try {
      if (powerSaveBlocker.isStarted(powerSaveId)) {
        powerSaveBlocker.stop(powerSaveId);
      }
    } catch (_) {}
    powerSaveId = null;
  }
  return false;
}

function pruneStalePopoutIcons() {
  if (SMOKE_TEST) return;
  try {
    const dir = path.join(os.tmpdir(), 'xtraplus-popout-icons');
    if (!fs.existsSync(dir)) return;
    const cutoff = Date.now() - 7 * 24 * 60 * 60 * 1000;
    for (const name of fs.readdirSync(dir)) {
      if (!name.endsWith('.ico')) continue;
      const full = path.join(dir, name);
      try {
        const st = fs.statSync(full);
        if (st.mtimeMs < cutoff) fs.unlinkSync(full);
      } catch (_) {}
    }
  } catch (_) {}
}

function restoreMainWindowFromTray() {
  if (mainWindow && !mainWindow.isDestroyed()) {
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
    emitToWindow(mainWindow, 'app-left-tray', null);
  }
}

function rebuildTrayMenu() {
  if (!tray || tray.isDestroyed()) return;
  const menu = Menu.buildFromTemplate([
    {
      label: trayLabels.open || 'Open XtraPlus Desktop',
      click: () => restoreMainWindowFromTray(),
    },
    { type: 'separator' },
    {
      label: trayLabels.quit || 'Quit',
      click: () => {
        quittingApp = true;
        app.quit();
      },
    },
  ]);
  tray.setContextMenu(menu);
}

function ensureTray() {
  if (SMOKE_TEST || (tray && !tray.isDestroyed())) {
    rebuildTrayMenu();
    return;
  }
  if (!fs.existsSync(ICON_PATH)) return;
  try {
    tray = new Tray(ICON_PATH);
    tray.setToolTip('XtraPlus Desktop');
    tray.on('click', () => restoreMainWindowFromTray());
    tray.on('double-click', () => restoreMainWindowFromTray());
    rebuildTrayMenu();
  } catch (err) {
    console.error('[electron] Failed to create system tray:', err?.message || err);
    tray = null;
  }
}

function destroyTray() {
  if (tray) {
    try {
      if (!tray.isDestroyed()) tray.destroy();
    } catch (_) {}
    tray = null;
  }
}

function handleSyncDesktopPrefs(args = {}) {
  if (typeof args.is_portable === 'boolean') {
    isPortableApp = args.is_portable;
  }
  if (typeof args.minimize_to_tray === 'boolean') {
    minimizeToTray = args.minimize_to_tray;
  }
  if (typeof args.compat_video_render_mode === 'string' && args.compat_video_render_mode.trim()) {
    writeCompatVideoRenderMode(args.compat_video_render_mode);
  } else if (typeof args.compat_video_render === 'boolean') {
    writeCompatVideoRenderMode(args.compat_video_render ? 'no_overlays' : 'off');
  }
  if (typeof args.tray_open_label === 'string' && args.tray_open_label.trim()) {
    trayLabels.open = args.tray_open_label.trim();
  }
  if (typeof args.tray_quit_label === 'string' && args.tray_quit_label.trim()) {
    trayLabels.quit = args.tray_quit_label.trim();
  }
  if (typeof args.ctx_cut_label === 'string' && args.ctx_cut_label.trim()) {
    contextMenuLabels.cut = args.ctx_cut_label.trim();
  }
  if (typeof args.ctx_copy_label === 'string' && args.ctx_copy_label.trim()) {
    contextMenuLabels.copy = args.ctx_copy_label.trim();
  }
  if (typeof args.ctx_paste_label === 'string' && args.ctx_paste_label.trim()) {
    contextMenuLabels.paste = args.ctx_paste_label.trim();
  }
  if (typeof args.ctx_select_all_label === 'string' && args.ctx_select_all_label.trim()) {
    contextMenuLabels.selectAll = args.ctx_select_all_label.trim();
  }
  if (typeof args.ctx_add_to_dict_label === 'string' && args.ctx_add_to_dict_label.trim()) {
    contextMenuLabels.addToDict = args.ctx_add_to_dict_label.trim();
  }
  if (typeof args.ctx_no_suggestions_label === 'string' && args.ctx_no_suggestions_label.trim()) {
    contextMenuLabels.noSuggestions = args.ctx_no_suggestions_label.trim();
  }
  if (typeof args.app_lang === 'string' || typeof args.spellcheck_enabled === 'boolean') {
    applySpellCheckerSettings(
      typeof args.app_lang === 'string' ? args.app_lang : spellcheckAppLang,
      typeof args.spellcheck_enabled === 'boolean' ? args.spellcheck_enabled : spellcheckEnabled
    );
  }
  if (typeof args.login_window_title === 'string' && args.login_window_title.trim()) {
    windowTitles.login = args.login_window_title.trim();
  }
  if (typeof args.code_window_title === 'string' && args.code_window_title.trim()) {
    windowTitles.code = args.code_window_title.trim();
  }
  if (!SMOKE_TEST) {
    if (minimizeToTray) {
      ensureTray();
    } else {
      if (mainWindow && !mainWindow.isDestroyed() && !mainWindow.isVisible()) {
        mainWindow.show();
      }
      destroyTray();
    }
    if (typeof args.launch_on_startup === 'boolean' && app.isPackaged) {
      try {
        app.setLoginItemSettings({
          openAtLogin: args.launch_on_startup,
          path: process.execPath,
        });
      } catch (err) {
        console.error('[electron] setLoginItemSettings failed:', err?.message || err);
      }
    }
  }
  return { ok: true };
}

function updateLastNormalMainBounds(win) {
  if (!win || win.isDestroyed() || win.isMinimized()) return;
  try {
    const b = win.getBounds();
    if (b && b.width >= 200 && b.height >= 120 && b.x > -10000 && b.y > -10000) {
      lastNormalMainBounds = { ...b };
    }
  } catch (_) {}
}

function getSafeMainDisplay() {
  try {
    if (mainWindow && !mainWindow.isDestroyed() && !mainWindow.isMinimized()) {
      const b = mainWindow.getBounds();
      if (b && b.width >= 200 && b.height >= 120 && b.x > -10000 && b.y > -10000) {
        lastNormalMainBounds = { ...b };
        return screen.getDisplayMatching(b);
      }
    }
    if (lastNormalMainBounds) {
      return screen.getDisplayMatching(lastNormalMainBounds);
    }
  } catch (_) {}
  return screen.getPrimaryDisplay();
}

function isValidPipBounds(b) {
  if (!b || !Number.isFinite(b.width) || !Number.isFinite(b.height)) return false;
  if (!Number.isFinite(b.x) || !Number.isFinite(b.y)) return false;
  if (b.x < -10000 || b.y < -10000) return false;
  if (b.width < 256 || b.height < 144) return false;
  const r = b.width / b.height;
  if (!Number.isFinite(r) || r < 0.45 || r > 2.6) return false;
  try {
    const disp = screen.getDisplayMatching(b) || screen.getPrimaryDisplay();
    const wa = disp.workArea;
    if (b.width > Math.round(wa.width * 0.85) || b.height > Math.round(wa.height * 0.85)) return false;
    return true;
  } catch (_) {
    return b.width <= 1280 && b.height <= 800;
  }
}

function enforcePipBounds(win, b) {
  if (!win || win.isDestroyed() || !b) return;
  if (!Number.isFinite(b.width) || !Number.isFinite(b.height)) return;
  try {
    if (win.isMaximized()) win.unmaximize();
  } catch (_) {}
  try {
    const target = {
      x: Math.round(b.x),
      y: Math.round(b.y),
      width: Math.round(b.width),
      height: Math.round(b.height),
    };
    win.setBounds(target, false);
    win.setContentSize(target.width, target.height);
  } catch (_) {}
}

function revealPipWindow(win) {
  if (!win || win.isDestroyed() || win._pipRevealed) return;
  win._pipRevealed = true;
  if (win._pipRevealTimer) {
    clearTimeout(win._pipRevealTimer);
    win._pipRevealTimer = null;
  }
  if (win._pipSettleTimer) {
    clearTimeout(win._pipSettleTimer);
    win._pipSettleTimer = null;
  }
  const b = win._pipTargetBounds;
  try {
    win.setOpacity(0);
  } catch (_) {}
  enforcePipBounds(win, b);
  try {
    if (win._pipIsAuto) {
      win.showInactive();
    } else {
      win.show();
    }
  } catch (_) {}
  // Re-enforce right after ShowWindow: on Windows, SW_SHOWNOACTIVATE from a minimized opener
  // can temporarily expand a frameless popup HWND to the opener's restored size.
  enforcePipBounds(win, b);

  let checks = 0;
  const settleAndRevealOpacity = () => {
    win._pipSettleTimer = null;
    if (!win || win.isDestroyed()) return;
    const target = win._pipTargetBounds || b;
    if (target) {
      let cur = null;
      try {
        cur = win.getBounds();
      } catch (_) {}
      const wrong =
        !cur ||
        win.isMaximized() ||
        Math.abs(cur.width - target.width) > 3 ||
        Math.abs(cur.height - target.height) > 3 ||
        Math.abs(cur.x - target.x) > 8 ||
        Math.abs(cur.y - target.y) > 8;
      if (wrong && checks < 8) {
        checks += 1;
        enforcePipBounds(win, target);
        win._pipSettleTimer = setTimeout(settleAndRevealOpacity, 28);
        return;
      }
      if (wrong) {
        enforcePipBounds(win, target);
      }
    }
    // Wait one compositor tick (~24ms) so Chromium swaps a full-size frame before making the HWND opaque
    win._pipSettleTimer = setTimeout(() => {
      win._pipSettleTimer = null;
      if (!win || win.isDestroyed()) return;
      try {
        if (win._pipTargetBounds) enforcePipBounds(win, win._pipTargetBounds);
        win.setAlwaysOnTop(true, 'floating');
        win.setOpacity(1);
        win._pipFullyVisible = true;
      } catch (_) {}
    }, 24);
  };
  win._pipSettleTimer = setTimeout(settleAndRevealOpacity, 20);
}

function attachAppNavigationGuard(win) {
  if (!win || win.isDestroyed()) return;
  const wc = win.webContents;
  const guardNav = (e, url) => {
    const u = String(url || '');
    if (!u.startsWith('xtra://app/')) {
      e.preventDefault();
    }
  };
  wc.on('will-navigate', guardNav);
  wc.on('will-redirect', guardNav);
}

function attachTwitchAuthWindowGuards(win) {
  if (!win || win.isDestroyed()) return;
  const wc = win.webContents;
  wc.on('will-navigate', (e, url) => {
    try {
      const parsed = new URL(String(url || ''));
      if (parsed.protocol !== 'https:') e.preventDefault();
    } catch (_) {
      e.preventDefault();
    }
  });
  wc.setWindowOpenHandler(({ url }) => {
    try {
      const parsed = new URL(String(url || ''));
      if (parsed.protocol === 'https:') {
        shell.openExternal(parsed.href).catch(() => {});
      }
    } catch (_) {}
    return { action: 'deny' };
  });
}

function attachPipWindowHandlers(wc) {
  if (!wc || wc.isDestroyed()) return;
  wc.setWindowOpenHandler(({ url, frameName }) => {
    if (frameName === 'xtra-pip' || frameName === 'xtra-pip-auto') {
      if (pipWindow && !pipWindow.isDestroyed()) {
        try { pipWindow.destroy(); } catch (_) {}
        pipWindow = null;
      }
      const isAutoPip = frameName === 'xtra-pip-auto';
      const display = getSafeMainDisplay();
      const wa = display.workArea;
      let pipW = 480;
      let pipH = 270;
      let px = Math.round(wa.x + Math.max(24, wa.width - pipW - 24));
      let py = Math.round(wa.y + Math.max(24, wa.height - pipH - 24));
      if (isValidPipBounds(lastPipBounds)) {
        const refDisp = screen.getDisplayMatching(lastPipBounds) || display;
        const rwa = refDisp.workArea;
        const initRatio = Number.isFinite(lastPipAspectRatio) && lastPipAspectRatio >= 0.45 && lastPipAspectRatio <= 2.6 ? lastPipAspectRatio : 16 / 9;
        pipW = Math.max(256, Math.min(Math.round(rwa.width * 0.85), Math.round(lastPipBounds.width)));
        pipH = Math.max(144, Math.min(Math.round(rwa.height * 0.85), Math.round(pipW / initRatio)));
        pipW = Math.max(256, Math.round(pipH * initRatio));
        px = Math.max(rwa.x, Math.min(rwa.x + rwa.width - pipW, Math.round(lastPipBounds.x)));
        py = Math.max(rwa.y, Math.min(rwa.y + rwa.height - pipH, Math.round(lastPipBounds.y)));
      }
      pendingPipOpen = {
        isAutoPip,
        bounds: { x: px, y: py, width: pipW, height: pipH },
      };
      return {
        action: 'allow',
        overrideBrowserWindowOptions: {
          title: 'XtraPlus PiP',
          width: pipW,
          height: pipH,
          minWidth: 256,
          minHeight: 144,
          x: px,
          y: py,
          useContentSize: true,
          paintWhenInitiallyHidden: true,
          show: false,
          opacity: 0,
          frame: false,
          thickFrame: false,
          alwaysOnTop: true,
          resizable: false,
          maximizable: false,
          fullscreenable: false,
          skipTaskbar: true,
          backgroundColor: '#000000',
          icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
          autoHideMenuBar: true,
          webPreferences: {
            preload: path.join(__dirname, 'preload.js'),
            contextIsolation: true,
            nodeIntegration: false,
            sandbox: true,
            backgroundThrottling: false,
            autoplayPolicy: 'no-user-gesture-required',
          },
        },
      };
    }
    if (url.startsWith('http://') || url.startsWith('https://')) {
      shell.openExternal(url).catch(() => {});
    }
    return { action: 'deny' };
  });

  wc.on('did-create-window', (childWin, details) => {
    if (details.frameName === 'xtra-pip' || details.frameName === 'xtra-pip-auto') {
      pipWindow = childWin;
      const openInfo = pendingPipOpen;
      pendingPipOpen = null;
      const isAuto = details.frameName === 'xtra-pip-auto' || Boolean(openInfo?.isAutoPip);
      const targetBounds = openInfo?.bounds || childWin.getBounds();
      const initRatio = Number.isFinite(lastPipAspectRatio) && lastPipAspectRatio >= 0.45 && lastPipAspectRatio <= 2.6 ? lastPipAspectRatio : 16 / 9;
      childWin._aspectRatio = initRatio;
      childWin._pipIsAuto = isAuto;
      childWin._pipRevealed = false;
      childWin._pipFullyVisible = false;
      childWin._pipTargetBounds = { ...targetBounds };
      try {
        childWin.setOpacity(0);
        enforcePipBounds(childWin, targetBounds);
        childWin.setAlwaysOnTop(true, 'floating');
      } catch (_) {}
      // Safety fallback in case video is paused and requestVideoFrameCallback doesn't fire
      childWin._pipRevealTimer = setTimeout(() => {
        revealPipWindow(childWin);
      }, 550);
      const rememberPipBounds = () => {
        if (!childWin.isDestroyed() && childWin._pipFullyVisible && !pipResizeSession) {
          try {
            const b = childWin.getBounds();
            const ratio = Number(childWin._aspectRatio) || 16 / 9;
            if (isValidPipBounds(b) && b.height > 0 && Math.abs((b.width / b.height) - ratio) <= 0.06) {
              lastPipBounds = b;
            }
          } catch (_) {}
        }
      };
      childWin.on('moved', rememberPipBounds);
      childWin.on('resized', rememberPipBounds);
      childWin.on('close', rememberPipBounds);
      childWin.on('closed', () => {
        if (childWin._pipRevealTimer) {
          clearTimeout(childWin._pipRevealTimer);
          childWin._pipRevealTimer = null;
        }
        if (childWin._pipSettleTimer) {
          clearTimeout(childWin._pipSettleTimer);
          childWin._pipSettleTimer = null;
        }
        pipResizeSession = null;
        if (pipWindow === childWin) pipWindow = null;
      });
    }
  });
}

// ---------------------------------------------------------------------------
// Native Electron windows (Main, PiP, Twitch Login, Device Activate, Clip)
// ---------------------------------------------------------------------------
function createMainWindow() {
  Menu.setApplicationMenu(null);
  const saved = SMOKE_TEST ? null : loadWindowState();

  const winOpts = {
    title: 'XtraPlus Desktop',
    width: saved?.width || 1440,
    height: saved?.height || 900,
    minWidth: 1024,
    minHeight: 680,
    backgroundColor: '#0e0e10',
    icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
    show: !SMOKE_TEST,
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      backgroundThrottling: false,
      autoplayPolicy: 'no-user-gesture-required',
    },
  };
  if (saved && Number.isFinite(saved.x) && Number.isFinite(saved.y)) {
    winOpts.x = saved.x;
    winOpts.y = saved.y;
  }

  mainWindow = new BrowserWindow(winOpts);
  attachAppNavigationGuard(mainWindow);
  attachInputContextMenu(mainWindow);
  attachUiZoom(mainWindow);
  if (saved?.maximized && !SMOKE_TEST) {
    mainWindow.maximize();
  }

  mainWindow.once('ready-to-show', () => updateLastNormalMainBounds(mainWindow));
  mainWindow.on('resize', () => {
    updateLastNormalMainBounds(mainWindow);
    scheduleSaveWindowState(mainWindow);
  });
  mainWindow.on('move', () => {
    updateLastNormalMainBounds(mainWindow);
    scheduleSaveWindowState(mainWindow);
  });
  mainWindow.on('maximize', () => {
    updateLastNormalMainBounds(mainWindow);
    scheduleSaveWindowState(mainWindow);
  });
  mainWindow.on('unmaximize', () => {
    updateLastNormalMainBounds(mainWindow);
    scheduleSaveWindowState(mainWindow);
  });
  updateLastNormalMainBounds(mainWindow);
  mainWindow.on('enter-full-screen', () => {
    emitToWindow(mainWindow, 'window-fullscreen-changed', { fullscreen: true });
  });
  mainWindow.on('leave-full-screen', () => {
    const restoreMax = Boolean(mainWindow._wasMaximizedBeforeFs);
    mainWindow._wasMaximizedBeforeFs = false;
    if (restoreMax && !mainWindow.isDestroyed() && !mainWindow.isMaximized()) {
      try { mainWindow.maximize(); } catch (_) {}
    }
    emitToWindow(mainWindow, 'window-fullscreen-changed', { fullscreen: false });
  });

  const emitAutoPipEvent = (channel, payload) => {
    emitToWindow(mainWindow, channel, payload);
  };

  const clearAutoPipTimers = () => {
    if (autoPipBlurTimer) {
      clearTimeout(autoPipBlurTimer);
      autoPipBlurTimer = null;
    }
    if (autoPipMinimizeTimer) {
      clearTimeout(autoPipMinimizeTimer);
      autoPipMinimizeTimer = null;
    }
  };

  mainWindow.on('minimize', () => {
    clearAutoPipTimers();
    if (SMOKE_TEST || quittingApp) return;
    // Wait briefly so Windows completes the iconic minimize transition cleanly before spawning the PiP HWND
    autoPipMinimizeTimer = setTimeout(() => {
      autoPipMinimizeTimer = null;
      if (!mainWindow || mainWindow.isDestroyed() || quittingApp) return;
      if (!mainWindow.isMinimized()) return;
      emitAutoPipEvent('window-auto-pip-trigger', { reason: 'minimize' });
    }, 140);
  });
  mainWindow.on('restore', () => {
    clearAutoPipTimers();
    updateLastNormalMainBounds(mainWindow);
    emitAutoPipEvent('window-auto-pip-restore', { reason: 'restore' });
  });
  mainWindow.on('show', () => {
    clearAutoPipTimers();
    updateLastNormalMainBounds(mainWindow);
    emitAutoPipEvent('window-auto-pip-restore', { reason: 'show' });
  });
  mainWindow.on('focus', () => {
    clearAutoPipTimers();
    updateLastNormalMainBounds(mainWindow);
    emitAutoPipEvent('window-auto-pip-restore', { reason: 'focus' });
  });
  mainWindow.on('blur', () => {
    if (autoPipBlurTimer) {
      clearTimeout(autoPipBlurTimer);
      autoPipBlurTimer = null;
    }
    if (SMOKE_TEST || quittingApp) return;
    autoPipBlurTimer = setTimeout(() => {
      autoPipBlurTimer = null;
      if (!mainWindow || mainWindow.isDestroyed()) return;
      if (mainWindow.isFocused() || !mainWindow.isVisible() || mainWindow.isMinimized()) return;
      if (BrowserWindow.getFocusedWindow()) return;
      emitAutoPipEvent('window-auto-pip-trigger', { reason: 'blur' });
    }, 180);
  });

  mainWindow.on('close', (e) => {
    saveWindowStateNow(mainWindow);
    if (minimizeToTray && !quittingApp && !SMOKE_TEST) {
      e.preventDefault();
      setPowerSaveBlock(false);
      if (pipWindow && !pipWindow.isDestroyed()) {
        try { pipWindow.destroy(); } catch (_) {}
        pipWindow = null;
        pipSession = null;
      }
      for (const entry of Array.from(popoutWindows.values())) {
        if (entry.win && !entry.win.isDestroyed()) {
          try { entry.win.destroy(); } catch (_) {}
        }
      }
      popoutWindows.clear();
      emitToWindow(mainWindow, 'app-entered-tray', null);
      ensureTray();
      mainWindow.hide();
    }
  });

  attachPipWindowHandlers(mainWindow.webContents);

  mainWindow.on('closed', () => {
    clearAutoPipTimers();
    setPowerSaveBlock(false);
    destroyTray();
    if (pipWindow && !pipWindow.isDestroyed()) {
      pipWindow.destroy();
    }
    if (loginWindow && !loginWindow.isDestroyed()) {
      loginWindow.destroy();
    }
    if (activateWindow && !activateWindow.isDestroyed()) {
      activateWindow.destroy();
    }
    for (const entry of Array.from(popoutWindows.values())) {
      if (entry.win && !entry.win.isDestroyed()) {
        try { entry.win.destroy(); } catch (_) {}
      }
    }
    popoutWindows.clear();
    mainWindow = null;
  });

  mainWindow.loadURL('xtra://app/index.html');
  return mainWindow;
}

async function handleOpenWebLogin(args = {}) {
  if (loginWindow && !loginWindow.isDestroyed()) {
    loginWindow.focus();
    return null;
  }

  // Always clear prior Twitch cookies in persist:twitch-auth so "Add account" / "Reconnect"
  // shows a fresh Twitch login form instead of silently re-capturing Account #1's cookie.
  const authSession = session.fromPartition('persist:twitch-auth');
  try {
    await authSession.clearStorageData({ storages: ['cookies', 'localstorage', 'sessionstorage'] });
  } catch (_) {}

  loginWindow = new BrowserWindow({
    title: `${windowTitles.login} — XtraPlus Desktop`,
    width: 520,
    height: 720,
    backgroundColor: '#0e0e10',
    icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
    autoHideMenuBar: true,
    webPreferences: {
      partition: 'persist:twitch-auth',
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
    },
  });
  attachTwitchAuthWindowGuards(loginWindow);
  attachInputContextMenu(loginWindow);

  const ua = getCleanChromeUserAgent(loginWindow);
  let captured = false;

  const tryCaptureCookie = async () => {
    if (captured || !loginWindow || loginWindow.isDestroyed()) return;
    try {
      const cookies = await loginWindow.webContents.session.cookies.get({
        url: 'https://www.twitch.tv',
        name: 'auth-token',
      });
      const hit = cookies.find((c) => c.name === 'auth-token' && c.value && c.value.trim());
      if (hit) {
        captured = true;
        const token = hit.value.trim();
        try {
          await callRustRpc('complete_web_login', { token });
          if (loginWindow && !loginWindow.isDestroyed()) {
            loginWindow.close();
          }
        } catch (err) {
          captured = false;
          console.error('[login] validate failed:', err.message);
        }
      }
    } catch (_) {}
  };

  const pollTimer = setInterval(tryCaptureCookie, 1200);
  const cookieListener = (_ev, cookie, _cause, removed) => {
    if (!removed && cookie && cookie.name === 'auth-token' && cookie.domain.includes('twitch.tv')) {
      tryCaptureCookie();
    }
  };
  authSession.cookies.on('changed', cookieListener);

  loginWindow.on('closed', () => {
    clearInterval(pollTimer);
    try {
      authSession.cookies.removeListener('changed', cookieListener);
    } catch (_) {}
    loginWindow = null;
  });

  await loginWindow.loadURL('https://www.twitch.tv/login', { userAgent: ua });
  return null;
}

async function handleStartCodeLogin() {
  const sess = await callRustRpc('start_code_login', {});
  if (sess && sess.user_code) {
    try { clipboard.writeText(sess.user_code); } catch (_) {}
  }
  if (sess && sess.verification_uri) {
    if (activateWindow && !activateWindow.isDestroyed()) {
      activateWindow.close();
    }
    // Keep persist:twitch-auth logged in ONLY if its auth-token matches the currently active
    // account's web_token (1-click activation). Otherwise clear stale cookies so twitch.tv/activate
    // never silently links the wrong account after switching accounts.
    const authSession = session.fromPartition('persist:twitch-auth');
    try {
      const cookies = await authSession.cookies.get({ url: 'https://www.twitch.tv', name: 'auth-token' });
      const currentCookieTok = cookies.find((c) => c.name === 'auth-token' && c.value)?.value?.trim() || '';
      const matches = currentCookieTok
        ? Boolean(await callRustRpc('check_active_web_token_matches', { token: currentCookieTok }))
        : false;
      if (!matches) {
        await authSession.clearStorageData({ storages: ['cookies', 'localstorage', 'sessionstorage'] });
      }
    } catch (_) {}

    activateWindow = new BrowserWindow({
      title: `${windowTitles.code}: ${sess.user_code} — XtraPlus Desktop`,
      width: 520,
      height: 680,
      backgroundColor: '#0e0e10',
      icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
      autoHideMenuBar: true,
      webPreferences: {
        partition: 'persist:twitch-auth',
        contextIsolation: true,
        nodeIntegration: false,
        sandbox: true,
      },
    });
    attachTwitchAuthWindowGuards(activateWindow);
    attachInputContextMenu(activateWindow);
    const ua = getCleanChromeUserAgent(activateWindow);
    activateWindow.on('closed', () => {
      activateWindow = null;
    });
    activateWindow.loadURL(sess.verification_uri, { userAgent: ua }).catch(() => {});
  }
  return sess;
}

async function handleOpenExternalUrl(args = {}) {
  let parsed;
  try {
    parsed = new URL(String(args?.url || '').trim());
  } catch (_) {
    throw new Error('Invalid URL (http/https only)');
  }
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
    throw new Error('Invalid URL (http/https only)');
  }
  await shell.openExternal(parsed.href);
  return null;
}

async function handleOpenHevcCodecStore() {
  try {
    await shell.openExternal('ms-windows-store://pdp/?ProductId=9nmzlz57r3t7');
  } catch (_) {
    await shell.openExternal('https://apps.microsoft.com/detail/9nmzlz57r3t7').catch(() => {});
  }
  return null;
}

// ---------------------------------------------------------------------------
// Floating External PiP Window (exact parity with Tauri version)
// ---------------------------------------------------------------------------
function handleOpenPipWindow(args) {
  const session = args.session || args;
  pipSession = { ...session };

  if (pipWindow && !pipWindow.isDestroyed()) {
    pipWindow.setTitle(session.channel_name || 'XtraPlus PiP');
    if (pipWindow.isMinimized()) pipWindow.restore();
    pipWindow.show();
    pipWindow.focus();
    emitToWindow(pipWindow, 'pip-update', pipSession);
    return null;
  }

  const display = getSafeMainDisplay();
  const wa = display.workArea;
  const pipW = 480;
  const pipH = 270;
  const px = Math.round(wa.x + Math.max(24, wa.width - pipW - 24));
  const py = Math.round(wa.y + Math.max(24, wa.height - pipH - 24));

  pipWindow = new BrowserWindow({
    title: session.channel_name || 'XtraPlus PiP',
    width: pipW,
    height: pipH,
    minWidth: 256,
    minHeight: 144,
    x: px,
    y: py,
    frame: false,
    alwaysOnTop: true,
    resizable: false,
    maximizable: false,
    fullscreenable: false,
    skipTaskbar: true,
    show: false,
    backgroundColor: '#000000',
    icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      backgroundThrottling: false,
      autoplayPolicy: 'no-user-gesture-required',
    },
  });

  attachAppNavigationGuard(pipWindow);
  pipWindow.setAlwaysOnTop(true, 'floating');
  pipWindow._aspectRatio = 16 / 9;

  pipWindow.on('closed', () => {
    const hadSession = Boolean(pipSession);
    pipSession = null;
    pipResizeSession = null;
    pipWindow = null;
    if (hadSession) {
      emitToWindow(mainWindow, 'pip-closed', {
        return_to_main: false,
        current_time: -1.0,
      });
    }
  });

  pipWindow.loadURL('xtra://app/pip.html');
  return null;
}

function handleClosePipWindow(args = {}) {
  const ret = Boolean(args.returnToMain ?? args.return_to_main ?? false);
  const ct = Number(args.currentTime ?? args.current_time ?? -1.0);
  const hadSession = Boolean(pipSession);
  pipSession = null;

  if (pipWindow && !pipWindow.isDestroyed()) {
    pipWindow.destroy();
    pipWindow = null;
  }
  if (hadSession) {
    emitToWindow(mainWindow, 'pip-closed', {
      return_to_main: ret,
      current_time: ct,
    });
  }
  if (ret && mainWindow && !mainWindow.isDestroyed()) {
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
  }
  return null;
}

function handlePipSyncVolume(args = {}) {
  const volume_percent = Number(args.volumePercent ?? args.volume_percent ?? 80);
  const muted = Boolean(args.muted);
  const fromPip = Boolean(args.fromPip ?? args.from_pip ?? false);
  if (pipSession) {
    pipSession.volume_percent = volume_percent;
    pipSession.muted = muted;
  }
  const payload = { volume_percent, muted };
  if (fromPip) {
    emitToWindow(mainWindow, 'pip-volume-changed', payload);
  } else {
    emitToWindow(pipWindow, 'pip-volume-from-main', payload);
  }
  return null;
}

function handlePipNotifyReady() {
  if (pipWindow && !pipWindow.isDestroyed()) {
    pipWindow.show();
    pipWindow.focus();
  }
  emitToWindow(mainWindow, 'pip-ready', null);
  return null;
}

async function handlePipStartDragging() {
  if (!pipWindow || pipWindow.isDestroyed()) return null;
  if (process.platform === 'win32') {
    try {
      const buf = pipWindow.getNativeWindowHandle();
      const hwnd =
        buf.length >= 8 ? Number(buf.readBigUInt64LE(0)) : buf.readUInt32LE(0);
      await callRustRpc('win32_start_drag', { hwnd });
    } catch (_) {}
  }
  return null;
}

// ---------------------------------------------------------------------------
// Multi-Window Independent Stream Popouts (Multi-Monitor support)
// ---------------------------------------------------------------------------
function handleOpenStreamPopout(args = {}) {
  const login = String(args.channel_login || args.channelLogin || '').trim().toLowerCase();
  if (!login) throw new Error('Missing channel_login for popout');

  for (const [existingId, entry] of popoutWindows.entries()) {
    if (entry.session.channel_login === login && entry.win && !entry.win.isDestroyed()) {
      if (entry.win.isMinimized()) entry.win.restore();
      entry.win.show();
      entry.win.focus();
      return { id: existingId, already_open: true };
    }
  }

  const popoutId = `pop-${popoutSeq++}`;
  const withChat = Boolean(args.with_chat ?? args.withChat ?? false);
  const handoffFromMain = Boolean(args.handoff_from_main ?? args.handoffFromMain ?? false);
  const channelName = String(args.channel_name || args.channelName || login);
  const theme = String(args.theme || 'dark');
  try {
    nativeTheme.themeSource = theme === 'light' ? 'light' : 'dark';
  } catch (_) {}

  const display = getSafeMainDisplay();
  const wa = display.workArea;
  const openCount = popoutWindows.size;
  const baseW = Math.min(withChat ? 1260 : 940, Math.max(640, wa.width - 80));
  const baseH = Math.min(540, Math.max(380, wa.height - 80));
  const offset = (openCount % 6) * 34;
  const x = Math.round(wa.x + Math.max(16, Math.min(wa.width - baseW - 16, Math.round((wa.width - baseW) / 2) + offset)));
  const y = Math.round(wa.y + Math.max(16, Math.min(wa.height - baseH - 16, Math.round((wa.height - baseH) / 2) + offset)));

  const session = {
    id: popoutId,
    channel_login: login,
    channel_name: channelName,
    channel_id: String(args.channel_id || args.channelId || ''),
    title: String(args.title || ''),
    game_name: String(args.game_name || args.gameName || ''),
    avatar_url: String(args.avatar_url || args.avatarUrl || ''),
    viewer_count: Number(args.viewer_count || args.viewerCount || 0),
    started_at: args.started_at || args.startedAt || null,
    with_chat: withChat,
    audio_only: Boolean(args.audio_only ?? args.audioOnly ?? false),
    handoff_from_main: handoffFromMain,
    fast_handoff: handoffFromMain,
    initial_volume: Number.isFinite(Number(args.volume_percent)) ? Number(args.volume_percent) : null,
    initial_muted: typeof args.muted === 'boolean' ? args.muted : null,
  };

  const win = new BrowserWindow({
    title: `${channelName} — XtraPlus Desktop`,
    width: baseW,
    height: baseH,
    minWidth: 460,
    minHeight: 260,
    x,
    y,
    frame: true,
    resizable: true,
    minimizable: true,
    maximizable: true,
    fullscreenable: true,
    autoHideMenuBar: true,
    show: false,
    backgroundColor: theme === 'light' ? '#f4f4f7' : '#0e0e10',
    icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      backgroundThrottling: false,
      autoplayPolicy: 'no-user-gesture-required',
    },
  });
  win.setMenuBarVisibility(false);
  attachAppNavigationGuard(win);
  attachInputContextMenu(win);
  attachUiZoom(win);

  // Give each streamer popout its own Windows taskbar identity & apply circular streamer avatar icon
  const safePopLogin = login.replace(/[^a-z0-9_-]/g, '_');
  const cachedIcon = session.avatar_url ? popoutIconCache.get(session.avatar_url) : null;
  if (cachedIcon && cachedIcon.image && fs.existsSync(cachedIcon.icoPath)) {
    try { win.setIcon(cachedIcon.image); } catch (_) {}
  }
  if (process.platform === 'win32' && typeof win.setAppDetails === 'function') {
    try {
      const details = {
        appId: `com.xtraplus.desktop.popout.${safePopLogin}`,
        relaunchDisplayName: `${channelName} — XtraPlus Desktop`,
      };
      if (cachedIcon && fs.existsSync(cachedIcon.icoPath)) {
        details.appIconPath = cachedIcon.icoPath;
        details.appIconIndex = 0;
      }
      win.setAppDetails(details);
    } catch (_) {}
  }
  if (session.avatar_url) {
    applyPopoutStreamerIcon(win, login, channelName, session.avatar_url).catch(() => {});
  }

  win.webContents.setWindowOpenHandler(({ url }) => {
    if (url.startsWith('http://') || url.startsWith('https://')) {
      shell.openExternal(url).catch(() => {});
    }
    return { action: 'deny' };
  });

  popoutWindows.set(popoutId, { win, session, shown: false });

  // Show popout as soon as UI paints (~150-250ms) so clicking "Fenêtre" feels instantaneous.
  // Keep a short 700ms safety fallback in case ready-to-show is delayed.
  const revealPopout = () => {
    const e = popoutWindows.get(popoutId);
    if (e && !e.shown && !win.isDestroyed()) {
      e.shown = true;
      win.show();
      win.focus();
    }
  };
  win.once('ready-to-show', revealPopout);
  setTimeout(revealPopout, 700);

  win.on('enter-full-screen', () => {
    emitToWindow(win, 'window-fullscreen-changed', { fullscreen: true });
  });
  win.on('leave-full-screen', () => {
    const restoreMax = Boolean(win._wasMaximizedBeforeFs);
    win._wasMaximizedBeforeFs = false;
    if (restoreMax && !win.isDestroyed() && !win.isMaximized()) {
      try { win.maximize(); } catch (_) {}
    }
    emitToWindow(win, 'window-fullscreen-changed', { fullscreen: false });
  });

  win.on('closed', () => {
    popoutWindows.delete(popoutId);
    callRustRpc('popout_disconnect_chat', { session_id: popoutId }).catch(() => {});
    emitToWindow(mainWindow, 'popout-closed', {
      id: popoutId,
      channel_login: login,
    });
  });

  win.loadURL(`xtra://app/index.html?popout=${encodeURIComponent(popoutId)}`);
  return { id: popoutId, already_open: false };
}

function handlePopoutUpdateIcon(args = {}) {
  const id = String(args.id || '');
  const entry = popoutWindows.get(id);
  if (!entry || !entry.win || entry.win.isDestroyed()) return false;
  const av = String(args.avatar_url || args.avatarUrl || '').trim();
  const name = String(args.channel_name || args.channelName || entry.session.channel_name || entry.session.channel_login);
  if (av && av !== entry.session.avatar_url) {
    entry.session.avatar_url = av;
    applyPopoutStreamerIcon(entry.win, entry.session.channel_login, name, av).catch(() => {});
    return true;
  }
  return false;
}

function handlePopoutHandoffReady(args = {}) {
  const id = String(args.id || '');
  const entry = popoutWindows.get(id);
  if (!entry) return null;
  if (!entry.shown && entry.win && !entry.win.isDestroyed()) {
    entry.shown = true;
    entry.win.show();
    entry.win.focus();
  }
  emitToWindow(mainWindow, 'popout-handoff-complete', {
    id,
    channel_login: entry.session.channel_login,
  });
  return null;
}

function handleFocusStreamPopout(args = {}) {
  const login = String(args.channel_login || args.channelLogin || '').trim().toLowerCase();
  const id = String(args.id || '');
  for (const [key, entry] of popoutWindows.entries()) {
    if ((id && key === id) || (login && entry.session.channel_login === login)) {
      if (entry.win && !entry.win.isDestroyed()) {
        if (entry.win.isMinimized()) entry.win.restore();
        entry.shown = true;
        entry.win.show();
        entry.win.focus();
        return true;
      }
    }
  }
  return false;
}

function handleCloseStreamPopout(args = {}) {
  const login = String(args.channel_login || args.channelLogin || '').trim().toLowerCase();
  const id = String(args.id || '');
  for (const [key, entry] of popoutWindows.entries()) {
    if ((id && key === id) || (login && entry.session.channel_login === login)) {
      if (entry.win && !entry.win.isDestroyed()) {
        entry.win.close();
        return true;
      }
    }
  }
  return false;
}

function handlePopoutSetAlwaysOnTop(args = {}) {
  const entry = popoutWindows.get(String(args.id || ''));
  if (!entry || !entry.win || entry.win.isDestroyed()) return false;
  const next = Boolean(args.enabled);
  entry.win.setAlwaysOnTop(next, 'floating');
  return next;
}

function handleSetWindowFullscreen(ev, args = {}) {
  const id = String(args?.id || '');
  let targetWin = id ? popoutWindows.get(id)?.win : null;
  if (!targetWin && ev && ev.sender) {
    targetWin = BrowserWindow.fromWebContents(ev.sender);
  }
  if (!targetWin) targetWin = mainWindow;
  if (!targetWin || targetWin.isDestroyed()) return false;
  const want = Boolean(args?.enabled);
  if (want && !targetWin.isFullScreen()) {
    targetWin._wasMaximizedBeforeFs = targetWin.isMaximized();
  }
  targetWin.setFullScreen(want);
  return targetWin.isFullScreen();
}

function handlePopoutToggleFullscreen(args = {}) {
  const entry = popoutWindows.get(String(args.id || ''));
  if (!entry || !entry.win || entry.win.isDestroyed()) return false;
  const next = !entry.win.isFullScreen();
  entry.win.setFullScreen(next);
  return next;
}

function handlePopoutAdjustWidth(args = {}) {
  const entry = popoutWindows.get(String(args.id || ''));
  if (!entry || !entry.win || entry.win.isDestroyed()) return null;
  if (entry.win.isMaximized() || entry.win.isFullScreen()) return null;
  const delta = Math.round(Number(args.delta) || 0);
  if (!delta) return null;
  const b = entry.win.getBounds();
  const wa = screen.getDisplayMatching(b).workArea;
  const nextW = Math.max(460, Math.min(wa.width, b.width + delta));
  const nextX = Math.max(wa.x, Math.min(wa.x + wa.width - nextW, b.x));
  entry.win.setBounds({ x: nextX, y: b.y, width: nextW, height: b.height }, false);
  return null;
}

function handlePopoutReturnToMain(args = {}) {
  const id = String(args.id || '');
  const entry = popoutWindows.get(id);
  const s = entry?.session;
  if (mainWindow && !mainWindow.isDestroyed()) {
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
    if (s) {
      // Do NOT close the popout immediately — mainWindow closes it on its first decoded frame for a zero-gap handoff!
      emitToWindow(mainWindow, 'popout-return-to-main', {
        id,
        channel_login: s.channel_login,
        channel_name: s.channel_name,
        channel_id: s.channel_id,
        title: s.title,
        game_name: s.game_name,
        avatar_url: s.avatar_url,
        viewer_count: s.viewer_count || 0,
        started_at: s.started_at || null,
        audio_only: Boolean(args.audio_only ?? s.audio_only ?? false),
        fast_handoff: true,
      });
      return null;
    }
  }
  if (entry && entry.win && !entry.win.isDestroyed()) {
    entry.win.close();
  }
  return null;
}

// ---------------------------------------------------------------------------
// Native GitHub Releases Auto-Updater (unsigned NSIS installer safe)
// ---------------------------------------------------------------------------
function parseSemver(verStr) {
  const clean = String(verStr || '').trim().replace(/^v/i, '');
  if (!clean) return null;
  const [core, pre = ''] = clean.split('-', 2);
  const parts = core.split('.').map((p) => Number.parseInt(p, 10));
  if (parts.some((n) => !Number.isFinite(n) || n < 0)) return null;
  while (parts.length < 3) parts.push(0);
  return { major: parts[0], minor: parts[1], patch: parts[2], pre };
}

function compareSemver(aStr, bStr) {
  const a = parseSemver(aStr);
  const b = parseSemver(bStr);
  if (!a || !b) return 0;
  if (a.major !== b.major) return a.major - b.major;
  if (a.minor !== b.minor) return a.minor - b.minor;
  if (a.patch !== b.patch) return a.patch - b.patch;
  if (a.pre === b.pre) return 0;
  if (!a.pre) return 1;
  if (!b.pre) return -1;
  return a.pre.localeCompare(b.pre);
}

function extractSha256FromRelease(release, asset) {
  if (asset && typeof asset.digest === 'string') {
    const m = asset.digest.trim().match(/^sha256:([a-fA-F0-9]{64})$/);
    if (m) return m[1].toLowerCase();
  }
  const body = String(release?.body || '');
  if (!body) return '';
  const labeled = body.match(/sha-?256[^\r\n`a-fA-F0-9]{0,20}`?([a-fA-F0-9]{64})`?/i);
  if (labeled) return labeled[1].toLowerCase();
  if (asset?.name) {
    const escaped = asset.name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const paired = body.match(new RegExp(`([a-fA-F0-9]{64})\\s+\\*?${escaped}`, 'i'));
    if (paired) return paired[1].toLowerCase();
  }
  return '';
}

function isAllowedUpdateUrl(rawUrl, isInitial = false) {
  let u;
  try {
    u = new URL(String(rawUrl || ''));
  } catch (_) {
    return false;
  }
  if (u.protocol !== 'https:') return false;
  const host = u.hostname.toLowerCase();
  if (!ALLOWED_UPDATE_DOWNLOAD_HOSTS.has(host)) return false;
  if (host === 'github.com') {
    return u.pathname.startsWith(`/${GITHUB_REPO}/releases/download/`);
  }
  if (isInitial) {
    return false;
  }
  return true;
}

function httpsGetJson(rawUrl, headers = {}, timeoutMs = 10000, redirectsLeft = 4) {
  return new Promise((resolve, reject) => {
    const req = https.get(rawUrl, { headers, timeout: timeoutMs }, (res) => {
      const code = res.statusCode || 0;
      if (code >= 300 && code < 400 && res.headers.location && redirectsLeft > 0) {
        res.resume();
        const nextUrl = new URL(res.headers.location, rawUrl).toString();
        return resolve(httpsGetJson(nextUrl, headers, timeoutMs, redirectsLeft - 1));
      }
      let raw = '';
      res.setEncoding('utf8');
      res.on('data', (chunk) => {
        raw += chunk;
        if (raw.length > 2 * 1024 * 1024) {
          req.destroy(new Error('GitHub API response too large'));
        }
      });
      res.on('end', () => {
        if (code < 200 || code >= 300) {
          return reject(new Error(`GitHub API HTTP ${code}`));
        }
        try {
          resolve(JSON.parse(raw));
        } catch (err) {
          reject(new Error(`Invalid GitHub API JSON: ${err.message}`));
        }
      });
    });
    req.on('timeout', () => req.destroy(new Error('GitHub API request timed out')));
    req.on('error', reject);
  });
}

async function handleCheckAppUpdate(args = {}) {
  const currentVersion = app.getVersion();
  if (process.platform !== 'win32') {
    // The upstream auto-updater installs a Windows NSIS .exe; on macOS/Linux
    // report no update instead of offering an installer that cannot run.
    return {
      has_update: false,
      skipped: true,
      current_version: currentVersion,
      latest_version: currentVersion,
      release_url: GITHUB_RELEASES_PAGE,
    };
  }
  if (SMOKE_TEST && !args?.manual) {
    return {
      has_update: false,
      skipped: true,
      current_version: currentVersion,
      latest_version: currentVersion,
      release_url: GITHUB_RELEASES_PAGE,
    };
  }

  const release = await httpsGetJson(GITHUB_LATEST_RELEASE_URL, {
    Accept: 'application/vnd.github+json',
    'User-Agent': `XtraPlus-Desktop/${currentVersion}`,
    'X-GitHub-Api-Version': '2022-11-28',
  });

  if (!release || release.draft || release.prerelease) {
    return {
      has_update: false,
      current_version: currentVersion,
      latest_version: currentVersion,
      release_url: GITHUB_RELEASES_PAGE,
    };
  }

  const tagName = String(release.tag_name || '').trim();
  const latestVersion = tagName.replace(/^v/i, '');
  const assets = Array.isArray(release.assets) ? release.assets : [];
  const exeAsset =
    assets.find((a) => /^XtraPlus-Desktop-Setup-.*\.exe$/i.test(String(a?.name || ''))) ||
    assets.find((a) => /\.exe$/i.test(String(a?.name || ''))) ||
    null;

  const hasUpdate = Boolean(
    latestVersion &&
      compareSemver(latestVersion, currentVersion) > 0 &&
      exeAsset &&
      isAllowedUpdateUrl(exeAsset.browser_download_url, true)
  );

  const payload = {
    has_update: hasUpdate,
    current_version: currentVersion,
    latest_version: latestVersion || currentVersion,
    tag_name: tagName,
    release_name: String(release.name || tagName || `v${latestVersion}`),
    release_url: String(release.html_url || GITHUB_RELEASES_PAGE),
    release_notes: String(release.body || ''),
    published_at: String(release.published_at || ''),
    asset_name: exeAsset ? String(exeAsset.name || '') : '',
    asset_url: exeAsset ? String(exeAsset.browser_download_url || '') : '',
    asset_size: exeAsset ? Number(exeAsset.size || 0) : 0,
    expected_sha256: extractSha256FromRelease(release, exeAsset),
  };
  if (hasUpdate && payload.asset_url) {
    lastVerifiedRelease = {
      version: payload.latest_version,
      asset_url: payload.asset_url,
      asset_name: payload.asset_name,
      asset_size: payload.asset_size,
      expected_sha256: payload.expected_sha256,
    };
  }
  return payload;
}

function handleCancelAppUpdateDownload() {
  if (!activeUpdateDownload) return { canceled: false };
  activeUpdateDownload.canceled = true;
  try { activeUpdateDownload.req?.destroy(); } catch (_) {}
  try { activeUpdateDownload.res?.destroy(); } catch (_) {}
  try { activeUpdateDownload.fileStream?.destroy(); } catch (_) {}
  if (activeUpdateDownload.partPath) {
    try { fs.unlinkSync(activeUpdateDownload.partPath); } catch (_) {}
  }
  activeUpdateDownload = null;
  emitToWindow(mainWindow, 'app-update-progress', { phase: 'canceled', downloaded: 0, total: 0, pct: 0 });
  return { canceled: true };
}

function streamDownloadToFile(rawUrl, partPath, expectedSize, stateObj, redirectsLeft = 6) {
  return new Promise((resolve, reject) => {
    if (stateObj.canceled) return reject(new Error('Download canceled'));
    const req = https.get(
      rawUrl,
      {
        headers: {
          'User-Agent': `XtraPlus-Desktop/${app.getVersion()}`,
          Accept: 'application/octet-stream',
        },
        timeout: 30000,
      },
      (res) => {
        stateObj.res = res;
        const code = res.statusCode || 0;
        if (code >= 300 && code < 400 && res.headers.location && redirectsLeft > 0) {
          res.resume();
          const nextUrl = new URL(res.headers.location, rawUrl).toString();
          if (!isAllowedUpdateUrl(nextUrl, false)) {
            return reject(new Error('Blocked unexpected update redirect host'));
          }
          return resolve(
            streamDownloadToFile(nextUrl, partPath, expectedSize, stateObj, redirectsLeft - 1)
          );
        }
        if (code < 200 || code >= 300) {
          res.resume();
          return reject(new Error(`Update download failed (HTTP ${code})`));
        }

        const total = Number(res.headers['content-length'] || expectedSize || 0);
        const hash = crypto.createHash('sha256');
        const out = fs.createWriteStream(partPath);
        stateObj.fileStream = out;

        let downloaded = 0;
        let lastEmitAt = 0;
        let settled = false;

        const fail = (err) => {
          if (settled) return;
          settled = true;
          try { out.destroy(); } catch (_) {}
          try { res.destroy(); } catch (_) {}
          reject(err);
        };

        out.on('error', fail);
        res.on('error', fail);

        res.on('data', (chunk) => {
          if (stateObj.canceled) {
            fail(new Error('Download canceled'));
            return;
          }
          downloaded += chunk.length;
          hash.update(chunk);
          if (!out.write(chunk)) {
            res.pause();
            out.once('drain', () => {
              if (!stateObj.canceled) res.resume();
            });
          }
          const now = Date.now();
          if (!stateObj.silentBg && (now - lastEmitAt >= 120 || (total > 0 && downloaded >= total))) {
            lastEmitAt = now;
            const pct = total > 0 ? Math.min(100, Math.round((downloaded / total) * 100)) : 0;
            emitToWindow(mainWindow, 'app-update-progress', {
              phase: 'downloading',
              downloaded,
              total,
              pct,
            });
          }
        });

        res.on('end', () => {
          if (stateObj.canceled) return fail(new Error('Download canceled'));
          const finishResolve = () => {
            if (settled) return;
            settled = true;
            resolve({
              downloaded,
              total: total || downloaded,
              sha256: hash.digest('hex').toLowerCase(),
            });
          };
          // Wait for 'close' so the OS file handle is fully released on Windows before rename/spawn
          if (out.closed) {
            finishResolve();
          } else {
            out.once('close', finishResolve);
            out.end();
          }
        });
      }
    );
    stateObj.req = req;
    req.on('timeout', () => req.destroy(new Error('Update download timed out')));
    req.on('error', (err) => {
      if (stateObj.canceled) reject(new Error('Download canceled'));
      else reject(err);
    });
  });
}

async function renameInstallerWithRetry(partPath, destPath) {
  const tryRename = async (targetPath, maxAttempts) => {
    let lastErr = null;
    for (let i = 0; i < maxAttempts; i++) {
      try {
        try { fs.unlinkSync(targetPath); } catch (_) {}
        fs.renameSync(partPath, targetPath);
        return targetPath;
      } catch (err) {
        lastErr = err;
        const code = err?.code || '';
        if (!['EBUSY', 'EPERM', 'EACCES'].includes(code) || i === maxAttempts - 1) {
          throw err;
        }
        await new Promise((r) => setTimeout(r, 200 * (i + 1)));
      }
    }
    throw lastErr;
  };
  try {
    return await tryRename(destPath, 5);
  } catch (err) {
    if (!['EBUSY', 'EPERM', 'EACCES'].includes(err?.code || '')) throw err;
    const altPath = destPath.replace(/\.exe$/i, `-${Date.now()}.exe`);
    return await tryRename(altPath, 5);
  }
}

function spawnDetachedOnce(exePath, args = []) {
  return new Promise((resolve, reject) => {
    let child;
    try {
      child = spawn(exePath, Array.isArray(args) ? args : [], {
        detached: true,
        stdio: 'ignore',
      });
    } catch (err) {
      return reject(err);
    }
    let settled = false;
    child.once('error', (err) => {
      if (!settled) {
        settled = true;
        reject(err);
      }
    });
    child.once('spawn', () => {
      if (!settled) {
        settled = true;
        try { child.unref(); } catch (_) {}
        resolve(child);
      }
    });
  });
}

async function launchInstallerWithRetry(exePath, args = []) {
  const safeArgs = Array.isArray(args) ? args : [];
  // Give Windows Defender / AV a brief moment to release its scan lock on the newly written .exe
  await new Promise((r) => setTimeout(r, 250));
  const retryDelays = [300, 450, 600, 800, 1000, 1200, 1500, 1500, 2000];
  let lastErr = null;
  for (let attempt = 0; attempt <= retryDelays.length; attempt++) {
    try {
      await spawnDetachedOnce(exePath, safeArgs);
      return;
    } catch (err) {
      lastErr = err;
      const code = err?.code || '';
      if (!['EBUSY', 'EACCES', 'EPERM', 'ETXTBSY'].includes(code)) break;
      if (attempt < retryDelays.length) {
        await new Promise((r) => setTimeout(r, retryDelays[attempt]));
      }
    }
  }
  // Native Win32 ShellExecuteW fallback for interactive (no-arg) installer launches
  if (safeArgs.length === 0) {
    const openErr = await shell.openPath(exePath);
    if (!openErr) return;
    throw lastErr || new Error(openErr);
  }
  throw lastErr || new Error('Failed to launch silent updater');
}

function quitAppForUpdate() {
  setTimeout(() => {
    quittingApp = true;
    setPowerSaveBlock(false);
    destroyTray();
    if (pipWindow && !pipWindow.isDestroyed()) {
      try { pipWindow.destroy(); } catch (_) {}
    }
    stopBackend();
    app.quit();
  }, 350);
}

async function downloadAndVerifyUpdateInstaller(args = {}, { emitProgress = true } = {}) {
  if (activeUpdateDownload) {
    throw new Error('An update download is already in progress');
  }
  // Always resolve update URL and SHA-256 directly from GitHub's latest release in main process
  // rather than blindly trusting renderer-supplied download URL or checksum.
  let verified = lastVerifiedRelease;
  if (!verified || !verified.asset_url || !/^[a-f0-9]{64}$/.test(verified.expected_sha256 || '')) {
    try {
      const fresh = await handleCheckAppUpdate({ manual: true });
      if (fresh && fresh.has_update && fresh.asset_url) {
        verified = lastVerifiedRelease;
      }
    } catch (_) {}
  }
  const assetUrl = String(verified?.asset_url || args.asset_url || args.assetUrl || '').trim();
  if (!isAllowedUpdateUrl(assetUrl, true)) {
    throw new Error('Invalid update download URL');
  }
  const rawName = path.basename(String(verified?.asset_name || args.asset_name || args.assetName || 'XtraPlus-Desktop-Setup.exe'));
  const safeName = /^[a-zA-Z0-9._-]+\.exe$/i.test(rawName) ? rawName : 'XtraPlus-Desktop-Setup.exe';
  const expectedSize = Number(verified?.asset_size || args.asset_size || args.assetSize || 0);
  const expectedSha256 = String(verified?.expected_sha256 || '').trim().toLowerCase();
  const targetVersion = String(verified?.version || args.latest_version || args.version || '').trim();
  if (!/^[a-f0-9]{64}$/.test(expectedSha256)) {
    throw new Error('Missing verified SHA-256 checksum for update installer');
  }

  // Reuse already-staged verified installer if exact match exists on disk
  if (
    stagedUpdate &&
    stagedUpdate.installerPath &&
    fs.existsSync(stagedUpdate.installerPath) &&
    (!targetVersion || stagedUpdate.version === targetVersion) &&
    (!/^[a-f0-9]{64}$/.test(expectedSha256) || stagedUpdate.sha256 === expectedSha256)
  ) {
    return {
      path: stagedUpdate.installerPath,
      sha256: stagedUpdate.sha256,
      downloaded: expectedSize,
      total: expectedSize,
      version: stagedUpdate.version,
      reused: true,
    };
  }

  const updateDir = path.join(os.tmpdir(), 'XtraPlus-Desktop-Update');
  fs.mkdirSync(updateDir, { recursive: true });
  const destPath = path.join(updateDir, safeName);
  const partPath = `${destPath}.${Date.now()}.part`;
  try { fs.unlinkSync(destPath); } catch (_) {}

  const dlState = { canceled: false, req: null, res: null, fileStream: null, partPath, silentBg: !emitProgress };
  activeUpdateDownload = dlState;

  try {
    if (emitProgress) {
      emitToWindow(mainWindow, 'app-update-progress', {
        phase: 'downloading',
        downloaded: 0,
        total: expectedSize,
        pct: 0,
      });
    }

    const result = await streamDownloadToFile(assetUrl, partPath, expectedSize, dlState);
    if (dlState.canceled) {
      throw new Error('Download canceled');
    }

    if (emitProgress) {
      emitToWindow(mainWindow, 'app-update-progress', {
        phase: 'verifying',
        downloaded: result.downloaded,
        total: result.total,
        pct: 100,
      });
    }

    if (result.downloaded < 1024 * 1024) {
      throw new Error('Downloaded installer appears incomplete');
    }
    if (expectedSize > 0 && result.downloaded !== expectedSize) {
      throw new Error(`Installer size mismatch (${result.downloaded} vs ${expectedSize} bytes)`);
    }
    if (result.sha256 !== expectedSha256) {
      throw new Error('Installer SHA-256 checksum verification failed');
    }

    const finalInstallerPath = await renameInstallerWithRetry(partPath, destPath);
    activeUpdateDownload = null;
    return {
      path: finalInstallerPath,
      sha256: result.sha256,
      downloaded: result.downloaded,
      total: result.total,
      version: targetVersion,
      reused: false,
    };
  } catch (err) {
    activeUpdateDownload = null;
    try { fs.unlinkSync(partPath); } catch (_) {}
    throw err;
  }
}

async function handleDownloadUpdateBackground(args = {}) {
  if (process.platform !== 'win32') {
    return { skipped: true, reason: 'unsupported_platform' };
  }
  if (isPortableApp || SMOKE_TEST) {
    return { skipped: true, reason: 'portable' };
  }
  const version = String(args.latest_version || args.version || '').trim();
  if (stagedUpdate && stagedUpdate.version === version && fs.existsSync(stagedUpdate.installerPath)) {
    return { ok: true, staged: true, version: stagedUpdate.version, sha256: stagedUpdate.sha256 };
  }
  if (activeUpdateDownload) {
    return { skipped: true, reason: 'busy' };
  }
  const res = await downloadAndVerifyUpdateInstaller(args, { emitProgress: false });
  stagedUpdate = {
    version: version || res.version || '',
    installerPath: res.path,
    sha256: res.sha256,
  };
  stagedUpdateApplied = false;
  emitToWindow(mainWindow, 'app-update-staged', {
    version: stagedUpdate.version,
    sha256: stagedUpdate.sha256,
  });
  return { ok: true, staged: true, version: stagedUpdate.version, sha256: stagedUpdate.sha256 };
}

async function handleApplyStagedUpdate(args = {}) {
  if (process.platform !== 'win32') {
    throw new Error('Automatic updates are only available on Windows');
  }
  if (isPortableApp) {
    throw new Error('Automatic updates are disabled in portable mode');
  }
  if (!stagedUpdate || !stagedUpdate.installerPath || !fs.existsSync(stagedUpdate.installerPath)) {
    throw new Error('No staged update available');
  }
  const relaunch = args.relaunch !== false;
  const silent = args.silent !== false;
  const launchArgs = silent
    ? relaunch
      ? ['/S', '--updated', '--force-run']
      : ['/S', '--updated']
    : [];
  const exePath = stagedUpdate.installerPath;
  stagedUpdateApplied = true;
  stagedUpdate = null;

  emitToWindow(mainWindow, 'app-update-progress', {
    phase: 'launching',
    downloaded: 0,
    total: 0,
    pct: 100,
  });

  await launchInstallerWithRetry(exePath, launchArgs);
  quitAppForUpdate();
  return { ok: true, path: exePath };
}

async function handleDownloadAndInstallUpdate(args = {}) {
  if (process.platform !== 'win32') {
    throw new Error('Automatic updates are only available on Windows');
  }
  const silent = Boolean(args.silent) && !isPortableApp;
  const res = await downloadAndVerifyUpdateInstaller(args, { emitProgress: true });
  // Mark any matching staged update as applied so before-quit won't spawn it a second time
  stagedUpdateApplied = true;
  stagedUpdate = null;

  emitToWindow(mainWindow, 'app-update-progress', {
    phase: 'launching',
    downloaded: res.downloaded,
    total: res.total,
    pct: 100,
  });

  const launchArgs = silent ? ['/S', '--updated', '--force-run'] : [];
  await launchInstallerWithRetry(res.path, launchArgs);
  quitAppForUpdate();
  return { ok: true, path: res.path, sha256: res.sha256 };
}

// ---------------------------------------------------------------------------
// IPC Router (matches every Tauri invoke() call 1:1)
// ---------------------------------------------------------------------------
ipcMain.handle('xtra:invoke', async (ev, cmd, args = {}) => {
  switch (cmd) {
    case 'open_web_login':
      return handleOpenWebLogin(args);
    case 'start_code_login':
      return handleStartCodeLogin();
    case 'open_external_url':
      return handleOpenExternalUrl(args);
    case 'open_hevc_codec_store':
      return handleOpenHevcCodecStore();
    case 'open_pip_window':
      return handleOpenPipWindow(args);
    case 'get_pip_session':
      return pipSession;
    case 'close_pip_window':
      return handleClosePipWindow(args);
    case 'pip_sync_volume':
      return handlePipSyncVolume(args);
    case 'pip_notify_ready':
      return handlePipNotifyReady();
    case 'pip_toggle_play':
      emitToWindow(mainWindow, 'pip-toggle-play', null);
      return null;
    case 'pip_sync_play_state':
      emitToWindow(pipWindow, 'pip-play-state', Boolean(args.paused));
      return null;
    case 'pip_start_dragging':
      return handlePipStartDragging();
    case 'pip_get_bounds':
          if (pipWindow && !pipWindow.isDestroyed()) {
            const b = pipWindow.getBounds();
            return { ...b, opacity: typeof pipWindow.getOpacity === 'function' ? pipWindow.getOpacity() : 1 };
          }
          return null;
    case 'pip_set_bounds':
      if (pipWindow && !pipWindow.isDestroyed() && args) {
        const cur = pipWindow.getBounds();
        const ratio = Number(pipWindow._aspectRatio) || 16 / 9;
        const w = Math.max(256, Math.round(Number.isFinite(Number(args.width)) ? Number(args.width) : cur.width));
        const h = Math.max(144, Math.round(Number.isFinite(Number(args.height)) ? Number(args.height) : Math.round(w / ratio)));
        const nextBounds = {
          x: Math.round(Number.isFinite(Number(args.x)) ? Number(args.x) : cur.x),
          y: Math.round(Number.isFinite(Number(args.y)) ? Number(args.y) : cur.y),
          width: w,
          height: h,
        };
        pipWindow.setBounds(nextBounds);
        lastPipBounds = nextBounds;
      }
      return null;
    case 'pip_resize_start':
      if (pipWindow && !pipWindow.isDestroyed()) {
        const edge = String(args?.edge || 'se').toLowerCase();
        const startBounds = pipWindow.getBounds();
        const startCursor = screen.getCursorScreenPoint();
        const ratio = Number(pipWindow._aspectRatio) || 16 / 9;
        const disp = screen.getDisplayMatching(startBounds) || screen.getPrimaryDisplay();
        pipResizeSession = {
          edge,
          startBounds,
          startCursor,
          ratio,
          workArea: disp.workArea,
          lastBounds: startBounds,
        };
      }
      return null;
    case 'pip_resize_move':
      if (pipWindow && !pipWindow.isDestroyed() && pipResizeSession) {
        const { edge, startBounds, startCursor, ratio, workArea, lastBounds } = pipResizeSession;
        const cur = screen.getCursorScreenPoint();
        const dx = cur.x - startCursor.x;
        const dy = cur.y - startCursor.y;
        const minW = 256;
        const maxW = Math.max(
          minW,
          Math.min(
            Math.round((workArea?.width || 1920) * 0.92),
            Math.round((workArea?.height || 1080) * 0.92 * ratio)
          )
        );

        let targetW = startBounds.width;
        if (edge === 'e') {
          targetW = startBounds.width + dx;
        } else if (edge === 'w') {
          targetW = startBounds.width - dx;
        } else if (edge === 's') {
          targetW = (startBounds.height + dy) * ratio;
        } else if (edge === 'n') {
          targetW = (startBounds.height - dy) * ratio;
        } else {
          // Smooth orthogonal projection onto the aspect-ratio diagonal (ratio, 1):
          // eliminates axis sign-flipping jumps & flashing on all 4 corners!
          const sx = edge.includes('w') ? -1 : 1;
          const sy = edge.includes('n') ? -1 : 1;
          const dw = sx * dx;
          const dh = sy * dy;
          const deltaW = ((dw * ratio + dh) * ratio) / (ratio * ratio + 1);
          targetW = startBounds.width + deltaW;
        }

        const clampedW = Math.max(minW, Math.min(maxW, Math.round(targetW)));
        const lockedH = Math.max(144, Math.round(clampedW / ratio));
        const lockedW = Math.max(minW, Math.round(lockedH * ratio));
        const x = edge.includes('w') ? startBounds.x + startBounds.width - lockedW : startBounds.x;
        const y = edge.includes('n') ? startBounds.y + startBounds.height - lockedH : startBounds.y;
        const nextResizeBounds = {
          x: Math.round(x),
          y: Math.round(y),
          width: lockedW,
          height: lockedH,
        };
        if (
          !lastBounds ||
          lastBounds.x !== nextResizeBounds.x ||
          lastBounds.y !== nextResizeBounds.y ||
          lastBounds.width !== nextResizeBounds.width ||
          lastBounds.height !== nextResizeBounds.height
        ) {
          pipResizeSession.lastBounds = nextResizeBounds;
          pipWindow._pipTargetBounds = nextResizeBounds;
          pipWindow.setBounds(nextResizeBounds, false);
          lastPipBounds = nextResizeBounds;
        }
      }
      return null;
    case 'pip_resize_end':
      pipResizeSession = null;
      return null;
    case 'pip_set_aspect_ratio':
      if (pipWindow && !pipWindow.isDestroyed()) {
        const raw = Number(args?.ratio);
        const ratio = Number.isFinite(raw) && raw >= 0.5 && raw <= 2.5 ? raw : 16 / 9;
        lastPipAspectRatio = ratio;
        if (Math.abs((pipWindow._aspectRatio || 16 / 9) - ratio) > 0.02) {
          pipWindow._aspectRatio = ratio;
          const cur = pipWindow._pipFullyVisible ? pipWindow.getBounds() : (pipWindow._pipTargetBounds || pipWindow.getBounds());
          const newH = Math.max(144, Math.round(cur.width / ratio));
          if (Math.abs(newH - cur.height) >= 4) {
            const nextB = { x: cur.x, y: cur.y, width: cur.width, height: newH };
            pipWindow._pipTargetBounds = nextB;
            enforcePipBounds(pipWindow, nextB);
          }
        }
      }
      return null;
    case 'pip_reveal_window':
      if (pipWindow && !pipWindow.isDestroyed()) {
        revealPipWindow(pipWindow);
      }
      return null;
    case 'pip_set_title':
      if (pipWindow && !pipWindow.isDestroyed() && typeof args?.title === 'string') {
        pipWindow.setTitle(args.title);
      }
      return null;
    case 'focus_main_window':
      if (mainWindow && !mainWindow.isDestroyed()) {
        if (mainWindow.isMinimized()) mainWindow.restore();
        mainWindow.show();
        mainWindow.focus();
      }
      return null;
    case 'get_electron_diag': {
      let gpuFeatures = {};
      let gpuInfo = null;
      try { gpuFeatures = app.getGPUFeatureStatus(); } catch (_) {}
      try { gpuInfo = await app.getGPUInfo('basic'); } catch (_) {}
      return {
        electron: process.versions.electron || '',
        chrome: process.versions.chrome || '',
        compatVideoRender: COMPAT_VIDEO_RENDER_MODE !== 'off',
        compatVideoRenderMode: COMPAT_VIDEO_RENDER_MODE,
        gpuFeatures,
        gpuDevice: gpuInfo?.gpuDevice?.[0] || null,
        auxAttributes: gpuInfo?.auxAttributes || null,
      };
    }
    case 'open_stream_popout':
      return handleOpenStreamPopout(args);
    case 'get_popout_session':
      return popoutWindows.get(String(args.id || ''))?.session || null;
    case 'list_stream_popouts':
      return Array.from(popoutWindows.values()).map((e) => ({
        id: e.session.id,
        channel_login: e.session.channel_login,
        channel_name: e.session.channel_name,
      }));
    case 'popout_handoff_ready':
      return handlePopoutHandoffReady(args);
    case 'popout_update_icon':
      return handlePopoutUpdateIcon(args);
    case 'focus_stream_popout':
      return handleFocusStreamPopout(args);
    case 'close_stream_popout':
      return handleCloseStreamPopout(args);
    case 'popout_set_always_on_top':
      return handlePopoutSetAlwaysOnTop(args);
    case 'popout_toggle_fullscreen':
      return handlePopoutToggleFullscreen(args);
    case 'set_window_fullscreen':
      return handleSetWindowFullscreen(ev, args);
    case 'popout_adjust_width':
      return handlePopoutAdjustWidth(args);
    case 'popout_return_to_main':
      return handlePopoutReturnToMain(args);
    case 'popout_play_state':
      emitToWindow(mainWindow, 'popout-play-state', {
        channel_login: String(args?.channel_login || args?.login || '').trim().toLowerCase(),
        paused: Boolean(args?.paused),
      });
      return null;
    case 'check_app_update':
      return handleCheckAppUpdate(args);
    case 'download_and_install_update':
      return handleDownloadAndInstallUpdate(args);
    case 'download_update_background':
      return handleDownloadUpdateBackground(args);
    case 'apply_staged_update':
      return handleApplyStagedUpdate(args);
    case 'get_staged_update':
      return stagedUpdate ? { version: stagedUpdate.version, sha256: stagedUpdate.sha256 } : null;
    case 'cancel_app_update_download':
      return handleCancelAppUpdateDownload();
    case 'set_power_save_block':
      return setPowerSaveBlock(Boolean(args?.active));
    case 'sync_desktop_prefs':
      return handleSyncDesktopPrefs(args || {});
    case 'relaunch_app': {
      if (SMOKE_TEST) return false;
      quittingApp = true;
      setPowerSaveBlock(false);
      destroyTray();
      if (pipWindow && !pipWindow.isDestroyed()) {
        try { pipWindow.destroy(); } catch (_) {}
      }
      for (const entry of Array.from(popoutWindows.values())) {
        if (entry.win && !entry.win.isDestroyed()) {
          try { entry.win.destroy(); } catch (_) {}
        }
      }
      popoutWindows.clear();
      stopBackend();
      app.relaunch();
      app.exit(0);
      return true;
    }
    case 'send_windows_notification': {
      const title = String(args?.title || 'XtraPlus Desktop').trim().slice(0, 140);
      const body = String(args?.body || '').trim().slice(0, 320);
      if (Notification.isSupported()) {
        try {
          const n = new Notification({
            title: title || 'XtraPlus Desktop',
            body,
            icon: fs.existsSync(ICON_PATH) ? ICON_PATH : undefined,
          });
          n.on('click', () => {
            if (mainWindow && !mainWindow.isDestroyed()) {
              if (mainWindow.isMinimized()) mainWindow.restore();
              mainWindow.show();
              mainWindow.focus();
            }
          });
          n.show();
        } catch (_) {}
      }
      return null;
    }
    case 'copy_to_clipboard':
      if (typeof args.text === 'string') {
        clipboard.writeText(args.text);
        return null;
      }
      return callRustRpc(cmd, args);
    default:
      return callRustRpc(cmd, args);
  }
});

// ---------------------------------------------------------------------------
// App bootstrap
// ---------------------------------------------------------------------------
app.on('second-instance', () => {
  if (mainWindow && !mainWindow.isDestroyed()) {
    if (mainWindow.isMinimized()) mainWindow.restore();
    mainWindow.show();
    mainWindow.focus();
    emitToWindow(mainWindow, 'app-left-tray', null);
  }
});

app.on('before-quit', () => {
  quittingApp = true;
  setPowerSaveBlock(false);
  destroyTray();
  if (backendPort) {
    callRustRpc('discord_rpc_update', { enabled: false, client_id: '', activity: null }).catch(() => {});
  }
  stopBackend();
  // If a verified background update is staged and not yet applied, silently install on exit (no relaunch)
  if (
    process.platform === 'win32' &&
    !SMOKE_TEST &&
    !isPortableApp &&
    !stagedUpdateApplied &&
    stagedUpdate &&
    stagedUpdate.installerPath &&
    fs.existsSync(stagedUpdate.installerPath)
  ) {
    stagedUpdateApplied = true;
    const exePath = stagedUpdate.installerPath;
    stagedUpdate = null;
    try {
      const child = spawn(exePath, ['/S', '--updated'], {
        detached: true,
        stdio: 'ignore',
      });
      child.unref();
    } catch (_) {}
  }
});

app.on('window-all-closed', () => {
  // macOS convention: closing all windows keeps the app (and backend) running
  // in the Dock until the user quits explicitly.
  if (process.platform === 'darwin' && !quittingApp && !SMOKE_TEST) {
    return;
  }
  if (!minimizeToTray || quittingApp || SMOKE_TEST) {
    setPowerSaveBlock(false);
    destroyTray();
    stopBackend();
    app.quit();
  }
});

app.on('activate', () => {
  if (process.platform === 'darwin' && (!mainWindow || mainWindow.isDestroyed())) {
    createMainWindow();
  } else if (mainWindow && !mainWindow.isDestroyed()) {
    mainWindow.show();
    mainWindow.focus();
  }
});

app.whenReady().then(async () => {
  pruneStalePopoutIcons();

  // Deny camera, microphone, geolocation, USB/HID/serial, etc. by default across app & auth sessions
  const ALLOWED_APP_PERMISSIONS = new Set(['fullscreen', 'clipboard-sanitized-write', 'notifications']);
  const applySessionPermissions = (sess, allowSet) => {
    if (!sess) return;
    sess.setPermissionRequestHandler((_wc, permission, callback) => {
      callback(allowSet.has(permission));
    });
    if (typeof sess.setPermissionCheckHandler === 'function') {
      sess.setPermissionCheckHandler((_wc, permission) => allowSet.has(permission));
    }
  };
  applySessionPermissions(session.defaultSession, ALLOWED_APP_PERMISSIONS);
  applySessionPermissions(session.fromPartition('persist:twitch-auth'), new Set());

  // Serve `ui/` safely over `xtra://app/...`
  protocol.handle('xtra', (request) => {
    const parsed = new URL(request.url);
    let relPath = decodeURIComponent(parsed.pathname || '/index.html');
    if (relPath === '/' || relPath === '') relPath = '/index.html';
    const fullPath = path.normalize(path.join(UI_DIR, relPath));
    if (fullPath !== UI_DIR && !fullPath.startsWith(UI_DIR + path.sep)) {
      return new Response('Forbidden', { status: 403 });
    }
    return net.fetch(pathToFileURL(fullPath).toString());
  });

  // Exact XtraPlus Android TvThumbnails.kt parity:
  // Intercept Twitch's grey-camera placeholder redirect (`302 -> 404_preview` / `404_processing`) on the fly
  // (zero extra HEAD requests!) so every live/VOD card across the entire app shows the blurred channel logo
  // immediately and smoothly switches to the real thumbnail as soon as Twitch generates it.
  const isTwitchPlaceholderUrl = (u) => {
    const lc = String(u || '').toLowerCase();
    return lc.includes('404_preview') || lc.includes('404_processing') || lc.includes('/_404/');
  };
  session.defaultSession.webRequest.onBeforeRequest(
    { urls: ['https://static-cdn.jtvnw.net/*'] },
    (details, callback) => {
      if (isTwitchPlaceholderUrl(details.url)) {
        return callback({ cancel: true });
      }
      callback({});
    }
  );
  session.defaultSession.webRequest.onHeadersReceived(
    { urls: ['https://static-cdn.jtvnw.net/previews-ttv/live_user_*'] },
    (details, callback) => {
      if (details.statusCode >= 300 && details.statusCode < 400 && details.responseHeaders) {
        for (const [k, vals] of Object.entries(details.responseHeaders)) {
          if (k.toLowerCase() === 'location' && Array.isArray(vals) && vals.some((v) => isTwitchPlaceholderUrl(v))) {
            return callback({ cancel: true });
          }
        }
      }
      callback({});
    }
  );

  try {
    const info = await startBackend();
    console.log(
      `[electron] Rust backend ready (rpc=127.0.0.1:${info.port}, hls_proxy=127.0.0.1:${info.proxy_port}, nv_drs=${info.nv_drs || 'none'})`
    );
    if (
      info.nv_drs === 'created' &&
      !SMOKE_TEST &&
      !process.argv.includes('--nv-drs-relaunched')
    ) {
      console.log(
        '[electron] NVIDIA DRS profile created — relaunching once so GPU process applies it immediately'
      );
      stopBackend();
      app.relaunch({ args: process.argv.slice(1).concat(['--nv-drs-relaunched']) });
      app.exit(0);
      return;
    }
    connectBackendEvents();
  } catch (err) {
    console.error('[electron] Failed to start Rust backend:', err);
    app.quit();
    return;
  }

  applySpellCheckerSettings('', true);
  const win = createMainWindow();

  if (SMOKE_TEST) {
    const consoleErrors = [];
    win.webContents.on('console-message', (_ev, level, message) => {
      if (level >= 2) consoleErrors.push({ level, message });
    });
    win.webContents.once('did-finish-load', async () => {
      try {
        await new Promise((r) => setTimeout(r, 2000));
        const report = await win.webContents.executeJavaScript(`(async () => {
          const mse = typeof MediaSource !== 'undefined';
          const h264 = mse && MediaSource.isTypeSupported('video/mp4; codecs="avc1.64002a"');
          const hevcHvc1 = mse && MediaSource.isTypeSupported('video/mp4; codecs="hvc1.1.6.L120.90"');
          const hevcHev1 = mse && MediaSource.isTypeSupported('video/mp4; codecs="hev1.1.6.L120.90"');
          const hevcMain10 = mse && MediaSource.isTypeSupported('video/mp4; codecs="hvc1.2.4.L120.B0"');
          const av1 = mse && MediaSource.isTypeSupported('video/mp4; codecs="av01.0.08M.08"');
          const hlsSupported = Boolean(window.Hls && window.Hls.isSupported());
          let hlsWorkerOk = false;
          try {
            const h = new window.Hls({ enableWorker: true });
            h.destroy();
            hlsWorkerOk = true;
          } catch (_) {}
          let mcHevc = null;
          if (navigator.mediaCapabilities && navigator.mediaCapabilities.decodingInfo) {
            mcHevc = await navigator.mediaCapabilities.decodingInfo({
              type: 'media-source',
              video: {
                contentType: 'video/mp4; codecs="hvc1.1.6.L120.90"',
                width: 2560,
                height: 1440,
                bitrate: 10000000,
                framerate: 60,
              }
            });
          }
          const boot = await window.__TAURI__.core.invoke('get_bootstrap');
          const sys = await window.__TAURI__.core.invoke('get_system_static_info');
          const tel = await window.__TAURI__.core.invoke('sample_app_telemetry');

          // Live test of frameless Electron PiP (manual + auto-pip) creation, opacity reveal, drag & locked 16:9 resize bounds
          let pipTest = { opened: false, videoIntact: false, exactInitialSize: false, revealedOpaque: false, dragged: false, resized16x9: false, autoPipExactSize: false, closed: false };
          const v = document.getElementById('mainVideo');
          const stage = document.getElementById('videoStage');
          const pw = window.open('about:blank', 'xtra-pip', 'width=480,height=270,popup=yes');
          if (pw && pw.document && v && stage) {
            pipTest.opened = true;
            pw.document.open();
            pw.document.write('<!doctype html><html><body style="margin:0;background:#000"><video id="pipVideo" muted autoplay playsinline></video></body></html>');
            pw.document.close();
            pipTest.videoIntact = v.parentElement === stage && v.ownerDocument === document;
            await window.__TAURI__.core.invoke('pip_reveal_window');
            await new Promise((r) => setTimeout(r, 180));
            const b1 = await window.__TAURI__.core.invoke('pip_get_bounds');
            if (b1 && b1.width > 0) {
              pipTest.exactInitialSize = b1.width === 480 && b1.height === 270;
              pipTest.revealedOpaque = b1.opacity === 1;
              await window.__TAURI__.core.invoke('pip_set_bounds', { x: b1.x - 40, y: b1.y - 30, width: b1.width, height: b1.height });
              const b2 = await window.__TAURI__.core.invoke('pip_get_bounds');
              pipTest.dragged = Boolean(b2 && b2.x === b1.x - 40 && b2.y === b1.y - 30 && b2.width === b1.width && b2.height === b1.height);
              await window.__TAURI__.core.invoke('pip_set_bounds', { x: b2.x, y: b2.y, width: 640, height: 360 });
              const b3 = await window.__TAURI__.core.invoke('pip_get_bounds');
              pipTest.resized16x9 = Boolean(b3 && b3.width === 640 && b3.height === 360);
            }
            pw.close();
            await new Promise((r) => setTimeout(r, 80));
            const pwAuto = window.open('about:blank', 'xtra-pip-auto', 'width=480,height=270,popup=yes');
            if (pwAuto && pwAuto.document) {
              pwAuto.document.open();
              pwAuto.document.write('<!doctype html><html><body style="margin:0;background:#000"><video id="pipVideo" muted autoplay playsinline></video></body></html>');
              pwAuto.document.close();
              await window.__TAURI__.core.invoke('pip_reveal_window');
              await new Promise((r) => setTimeout(r, 180));
              const ba = await window.__TAURI__.core.invoke('pip_get_bounds');
              pipTest.autoPipExactSize = Boolean(ba && ba.width >= 256 && ba.width <= 800 && ba.height >= 144 && ba.height <= 600 && ba.opacity === 1);
              pwAuto.close();
            }
            pipTest.closed = true;
          }

          // Live test of Chat Overlay DOM/config, Auto PiP hooks, and same-origin iframe Stream Tabs + Mini-Player lifecycle
          const topbarChildren = Array.from(document.querySelector('.topbar')?.children || []).map((el) => el.id || el.className);
          const tabBridge = window.__xtraTabBridge;
          let tabOpened = false;
          let tabMuted = false;
          let tabReplaced = false;
          let tabBgGpuHidden = false;
          let tabBgInstantRestore = false;
          let tabFocusPersistsOffWatch = false;
          let tabMiniDockedOffWatch = false;
          let tabMiniUndockedOnWatch = false;
          let tabClosed = false;
          if (tabBridge && typeof tabBridge._smokeTest === 'function') {
            const tr = await tabBridge._smokeTest();
            tabOpened = Boolean(tr?.opened);
            tabMuted = Boolean(tr?.muted);
            tabReplaced = Boolean(tr?.replaced);
            tabBgGpuHidden = Boolean(tr?.bgTabGpuHidden);
            tabBgInstantRestore = Boolean(tr?.bgTabInstantRestore);
            tabFocusPersistsOffWatch = Boolean(tr?.focusPersistsOffWatch);
            tabMiniDockedOffWatch = Boolean(tr?.miniDockedOffWatch);
            tabMiniUndockedOnWatch = Boolean(tr?.miniUndockedOnWatch);
            tabClosed = Boolean(tr?.closed);
          }
          const featuresTest = {
            chatOverlayDom: Boolean(document.getElementById('btnChatOverlay') && document.getElementById('chatOverlayBar') && document.getElementById('covAnchorGroup')),
            chatOverlayConfig: typeof boot?.config?.chat?.overlay_opacity === 'number' && typeof boot?.config?.chat?.overlay_anchor === 'string' && typeof boot?.config?.chat?.overlay_font_size === 'number',
            autoPipConfig: typeof boot?.config?.player?.auto_pip_mode === 'string',
            bgTabQualityRemoved: !('bg_tab_quality' in (boot?.config?.player || {})),
            autoPipHooks: typeof window.triggerAutoPip === 'function' && typeof window.restoreFromAutoPip === 'function',
            tabsPlacementBetweenBrandAndSearch:
              topbarChildren.indexOf('topbar-left') >= 0 &&
              topbarChildren.indexOf('topbarStreamTabs') === topbarChildren.indexOf('topbar-left') + 1 &&
              topbarChildren.indexOf('search-wrap') === topbarChildren.indexOf('topbarStreamTabs') + 1,
            noObscuredVeil: !document.getElementById('tabObscuredVeil'),
            tabOpened,
            tabMuted,
            tabReplaced,
            tabBgGpuHidden,
            tabBgInstantRestore,
            tabFocusPersistsOffWatch,
            tabMiniDockedOffWatch,
            tabMiniUndockedOnWatch,
            tabClosed,
          };

          return {
            title: document.title,
            runtime: window.__XTRA_RUNTIME__,
            hlsSupported,
            hlsWorkerOk,
            pipTest,
            featuresTest,
            codecs: { h264, hevcHvc1, hevcHev1, hevcMain10, av1, mcHevc },
            bootstrap: { version: boot.version, proxy_port: boot.proxy_port, accounts: boot.accounts.length },
            sys: { gpu: sys.gpu_name, cpu: sys.cpu_name },
            telemetry: tel,
          };
        })()`);
        report.consoleErrors = consoleErrors;
        console.log('SMOKE_REPORT=' + JSON.stringify(report));
      } catch (err) {
        console.error('SMOKE_ERROR=', err);
      } finally {
        stopBackend();
        app.quit();
      }
    });
  }
});
