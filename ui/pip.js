'use strict';

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const root = document.getElementById('pipRoot');
const video = document.getElementById('pipVideo');
const loader = document.getElementById('pipLoader');
const osd = document.getElementById('pipOsd');
const liveDot = document.getElementById('pipLiveDot');
const nameEl = document.getElementById('pipName');
const btnPlay = document.getElementById('btnPlay');
const btnMute = document.getElementById('btnMute');
const volSlider = document.getElementById('volSlider');
const volPct = document.getElementById('volPct');

const ICON_PLAY = '<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor"><path d="M7 5.2a1 1 0 0 1 1.52-.85l10.2 6.8a1 1 0 0 1 0 1.7l-10.2 6.8A1 1 0 0 1 7 18.8V5.2z"/></svg>';
const ICON_PAUSE = '<svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4.5" width="4.2" height="15" rx="1.2"/><rect x="13.8" y="4.5" width="4.2" height="15" rx="1.2"/></svg>';
const ICON_VOL_HIGH = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" fill="currentColor"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/></svg>';
const ICON_VOL_LOW = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" fill="currentColor"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/></svg>';
const ICON_VOL_OFF = '<svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" fill="currentColor"/><line x1="22" y1="9" x2="16" y2="15"/><line x1="16" y1="9" x2="22" y2="15"/></svg>';

let hls = null;
let pc = null;
let bc = null;
let rtcMode = false;
let mainPaused = false;
let session = null;
let vol = 80;
let maxVol = 100;
let muted = false;
let audioCompressor = false;
let wheelVolumeEnabled = true;
let wheelStep = 5;
let osdTimer = null;
let awaitingHandoff = true;
let rtcFallbackTimer = null;
let pipAudioCtx = null;
let pipAudioSrc = null;
let pipCompNode = null;
let pipMakeupNode = null;
let pipLimiterNode = null;
let pipGainNode = null;

function ensurePipWebAudio() {
  if (pipAudioCtx) {
    if (pipAudioCtx.state === 'suspended') pipAudioCtx.resume().catch(() => {});
    return;
  }
  try {
    const AudioCtx = window.AudioContext || window.webkitAudioContext;
    const ctx = new AudioCtx();
    const src = ctx.createMediaElementSource(video);

    const comp = ctx.createDynamicsCompressor();
    comp.threshold.value = -42;
    comp.knee.value = 35;
    comp.ratio.value = 3.0;
    comp.attack.value = 0.003;
    comp.release.value = 0.25;

    const makeup = ctx.createGain();
    makeup.gain.value = 2.2;

    const limiter = ctx.createDynamicsCompressor();
    limiter.threshold.value = -2;
    limiter.knee.value = 4;
    limiter.ratio.value = 20;
    limiter.attack.value = 0.001;
    limiter.release.value = 0.05;

    const gain = ctx.createGain();
    gain.connect(ctx.destination);

    pipAudioCtx = ctx;
    pipAudioSrc = src;
    pipCompNode = comp;
    pipMakeupNode = makeup;
    pipLimiterNode = limiter;
    pipGainNode = gain;
  } catch (_) {}
}

window.addEventListener('beforeunload', () => {
  if (pipAudioCtx) {
    try { pipAudioCtx.close(); } catch (_) {}
    pipAudioCtx = null;
  }
});

const PIP_I18N = {
  en: { returnBtn: 'Return to player', closeBtn: 'Close PiP', playBtn: 'Play / Pause', muteBtn: 'Mute', muted: 'Muted' },
  fr: { returnBtn: 'Revenir dans le lecteur', closeBtn: 'Fermer le PiP', playBtn: 'Lecture / Pause', muteBtn: 'Muet', muted: 'Muet' },
  de: { returnBtn: 'Zurück zum Player', closeBtn: 'PiP schließen', playBtn: 'Wiedergabe / Pause', muteBtn: 'Stummschalten', muted: 'Stumm' },
  es: { returnBtn: 'Volver al reproductor', closeBtn: 'Cerrar PiP', playBtn: 'Reproducir / Pausar', muteBtn: 'Silenciar', muted: 'Silenciado' },
  it: { returnBtn: 'Torna al lettore', closeBtn: 'Chiudi PiP', playBtn: 'Riproduci / Pausa', muteBtn: 'Muto', muted: 'Muto' },
  'pt-BR': { returnBtn: 'Voltar ao reprodutor', closeBtn: 'Fechar PiP', playBtn: 'Reproduzir / Pausar', muteBtn: 'Silenciar', muted: 'Mudo' },
  ru: { returnBtn: 'Вернуться в плеер', closeBtn: 'Закрыть PiP', playBtn: 'Воспроизведение / Пауза', muteBtn: 'Без звука', muted: 'Без звука' },
  pl: { returnBtn: 'Wróć do odtwarzacza', closeBtn: 'Zamknij PiP', playBtn: 'Odtwórz / Pauza', muteBtn: 'Wycisz', muted: 'Wyciszono' },
  tr: { returnBtn: 'Oynatıcıya dön', closeBtn: 'PiP kapat', playBtn: 'Oynat / Duraklat', muteBtn: 'Sessize al', muted: 'Sessiz' },
  ar: { returnBtn: 'العودة إلى المشغل', closeBtn: 'إغلاق PiP', playBtn: 'تشغيل / إيقاف مؤقت', muteBtn: 'كتم الصوت', muted: 'مكتوم' },
  gl: { returnBtn: 'Volver ao reprodutor', closeBtn: 'Pechar PiP', playBtn: 'Reproducir / Pausar', muteBtn: 'Silenciar', muted: 'Silenciado' },
  id: { returnBtn: 'Kembali ke pemutar', closeBtn: 'Tutup PiP', playBtn: 'Putar / Jeda', muteBtn: 'Bisukan', muted: 'Dibisukan' },
  ja: { returnBtn: 'プレーヤーに戻る', closeBtn: 'PiPを閉じる', playBtn: '再生 / 一時停止', muteBtn: 'ミュート', muted: 'ミュート' },
  'zh-CN': { returnBtn: '返回播放器', closeBtn: '关闭画中画', playBtn: '播放 / 暂停', muteBtn: '静音', muted: '已静音' },
  'zh-TW': { returnBtn: '返回播放器', closeBtn: '關閉子母畫面', playBtn: '播放 / 暫停', muteBtn: '靜音', muted: '已靜音' },
};
let pipStrings = PIP_I18N.fr;

function applyPipLang(lang) {
  pipStrings = PIP_I18N[lang] || PIP_I18N.en;
  document.documentElement.lang = lang || 'en';
  document.documentElement.dir = lang === 'ar' ? 'rtl' : 'ltr';
  document.getElementById('btnReturn').title = pipStrings.returnBtn;
  document.getElementById('btnClose').title = pipStrings.closeBtn;
  btnPlay.title = pipStrings.playBtn;
  btnMute.title = pipStrings.muteBtn;
}

function flashOsd(text) {
  osd.textContent = text;
  osd.classList.add('show');
  clearTimeout(osdTimer);
  osdTimer = setTimeout(() => osd.classList.remove('show'), 950);
}

function paintVolume() {
  const eff = muted ? 0 : Math.max(0, Math.min(maxVol, Math.round(vol)));
  const shouldMute = rtcMode || awaitingHandoff || eff === 0;
  video.muted = shouldMute;
  const needsWebAudio = !shouldMute && (audioCompressor || eff > 100);
  if (needsWebAudio && !pipAudioCtx) {
    ensurePipWebAudio();
  }
  if (pipAudioCtx && pipGainNode && pipAudioSrc && pipCompNode) {
    if (pipAudioCtx.state === 'suspended' && !shouldMute) pipAudioCtx.resume().catch(() => {});
    video.volume = 1.0;
    pipGainNode.gain.value = shouldMute ? 0 : eff / 100;
    try {
      pipAudioSrc.disconnect();
      pipCompNode.disconnect();
      pipMakeupNode.disconnect();
      pipLimiterNode.disconnect();
      if (audioCompressor) {
        pipAudioSrc.connect(pipCompNode);
        pipCompNode.connect(pipMakeupNode);
        pipMakeupNode.connect(pipLimiterNode);
        pipLimiterNode.connect(pipGainNode);
      } else {
        pipAudioSrc.connect(pipGainNode);
      }
    } catch (_) {}
  } else {
    video.volume = Math.min(1, eff / 100);
  }
  volSlider.max = String(maxVol);
  volSlider.value = String(eff);
  const pct = maxVol > 0 ? (eff / maxVol) * 100 : 0;
  const accent = getComputedStyle(document.documentElement).getPropertyValue('--accent').trim() || '#9146ff';
  volSlider.style.background =
    eff <= 0
      ? 'rgba(255,255,255,0.28)'
      : `linear-gradient(to right, ${accent} 0%, ${accent} ${pct}%, rgba(255,255,255,0.28) ${pct}%, rgba(255,255,255,0.28) 100%)`;
  volPct.textContent = `${eff}%`;
  btnMute.innerHTML = eff === 0 ? ICON_VOL_OFF : eff < 50 ? ICON_VOL_LOW : ICON_VOL_HIGH;
}

function syncPlayIcon() {
  const p = rtcMode ? mainPaused : Boolean(video.paused);
  btnPlay.innerHTML = p ? ICON_PLAY : ICON_PAUSE;
  root.classList.toggle('is-paused', p);
}

function pushVolumeToMain() {
  invoke('pip_sync_volume', { volumePercent: vol, muted, fromPip: true }).catch(() => {});
}

function completeHandoff() {
  if (!awaitingHandoff) return;
  awaitingHandoff = false;
  clearTimeout(rtcFallbackTimer);
  paintVolume();
  invoke('pip_notify_ready').catch(() => {});
}

function cleanupRtc() {
  clearTimeout(rtcFallbackTimer);
  if (pc) { try { pc.close(); } catch (_) {} pc = null; }
  if (bc) { try { bc.close(); } catch (_) {} bc = null; }
}

function startHlsFallback(sess) {
  cleanupRtc();
  rtcMode = false;
  if (hls) { try { hls.destroy(); } catch (_) {} hls = null; }
  const url = sess?.url || '';
  if (!url) { completeHandoff(); return; }
  const isDirectMp4 = /\.mp4(\?|$)/i.test(url) && !/\.m3u8/i.test(url);
  if (isDirectMp4 || !window.Hls || !window.Hls.isSupported()) {
    video.srcObject = null;
    video.src = url;
    if (sess.is_vod && sess.start_time > 0) video.currentTime = sess.start_time;
    video.play().catch(() => {});
    return;
  }
  const isSwapPlus = !sess.is_vod && !sess.is_live_vod && sess.adblock_mode === 'SwapPlus';
  const cfg = {
    lowLatencyMode: false,
    enableWorker: true,
    capLevelToPlayerSize: true,
    testBandwidth: false,
    abrEwmaDefaultEstimate: 20_000_000,
    abrEwmaFastLive: 1.5,
    abrEwmaSlowLive: 3.0,
    startPosition: sess.is_vod && sess.start_time > 0 ? sess.start_time : -1,
    backBufferLength: 10,
    maxBufferLength: 16,
    maxMaxBufferLength: 24,
  };
  if (sess.is_live_vod) { cfg.liveSyncDuration = 32; cfg.liveMaxLatencyDuration = Infinity; cfg.maxLiveSyncPlaybackRate = 1.0; }
  else if (sess.is_vod) { cfg.liveSyncDurationCount = 3; cfg.liveMaxLatencyDurationCount = Infinity; }
  else if (isSwapPlus && sess.low_latency) { cfg.liveSyncDuration = 4.5; cfg.liveMaxLatencyDuration = 12.0; cfg.maxLiveSyncPlaybackRate = 1.02; }
  else if (sess.low_latency) { cfg.liveSyncDuration = 3.5; cfg.liveMaxLatencyDuration = 10.0; cfg.maxLiveSyncPlaybackRate = 1.02; }
  else { cfg.liveSyncDuration = 8.0; cfg.liveMaxLatencyDuration = 18.0; cfg.maxLiveSyncPlaybackRate = 1.02; }

  video.srcObject = null;
  hls = new window.Hls(cfg);
  hls.on(window.Hls.Events.MANIFEST_PARSED, () => video.play().catch(() => {}));
  hls.loadSource(url);
  hls.attachMedia(video);
}

function startStream(sess) {
  session = sess;
  if (!sess) return;
  applyPipLang(sess.lang || 'en');
  if (sess.accent) document.documentElement.style.setProperty('--accent', sess.accent);
  document.title = sess.channel_name || sess.channel_login || 'XtraPlus';
  nameEl.textContent = sess.channel_name || sess.channel_login || 'XtraPlus';
  liveDot.classList.toggle('hidden', Boolean(sess.is_vod));
  maxVol = sess.audio_boost_200 || sess.volume_percent > 100 ? 200 : 100;
  audioCompressor = Boolean(sess.audio_compressor);
  vol = Number.isFinite(sess.volume_percent) ? Math.max(0, Math.min(200, sess.volume_percent)) : 80;
  muted = Boolean(sess.muted);
  wheelVolumeEnabled = sess.wheel_volume_enabled !== false;
  wheelStep = Math.max(1, Number(sess.wheel_step) || 5);
  awaitingHandoff = true;
  paintVolume();
  loader.classList.remove('hidden');
  startHlsFallback(sess);
  if (typeof video.requestVideoFrameCallback === 'function') {
    video.requestVideoFrameCallback(() => {
      loader.classList.add('hidden');
      syncPlayIcon();
      completeHandoff();
    });
  }
}

const syncPipVideoRatio = () => {
  if (video.videoWidth > 0 && video.videoHeight > 0) {
    invoke('pip_set_aspect_ratio', { ratio: video.videoWidth / video.videoHeight }).catch(() => {});
  }
};
video.addEventListener('loadedmetadata', syncPipVideoRatio);
video.addEventListener('resize', syncPipVideoRatio);
video.addEventListener('playing', () => {
  loader.classList.add('hidden');
  syncPlayIcon();
  syncPipVideoRatio();
  completeHandoff();
});
video.addEventListener('waiting', () => { if (!rtcMode) loader.classList.remove('hidden'); });
video.addEventListener('play', syncPlayIcon);
video.addEventListener('pause', syncPlayIcon);

root.addEventListener('mousedown', (e) => {
  if (e.button !== 0 || e.target.closest('button, input, .pip-resize-handle')) return;
  invoke('pip_start_dragging').catch(() => {});
});
root.addEventListener('dblclick', (e) => {
  if (e.target.closest('button, input, .pip-resize-handle')) return;
  invoke('close_pip_window', { returnToMain: true, currentTime: rtcMode ? -1 : video.currentTime || -1 }).catch(() => {});
});

let resizeActiveEdge = null;
let resizeRafPending = false;
document.querySelectorAll('.pip-resize-handle').forEach((handle) => {
  handle.addEventListener('pointerdown', (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    resizeActiveEdge = handle.dataset.edge || 'se';
    try { handle.setPointerCapture(e.pointerId); } catch (_) {}
    invoke('pip_resize_start', { edge: resizeActiveEdge }).catch(() => {});
  });
  handle.addEventListener('pointermove', (e) => {
    if (!resizeActiveEdge) return;
    e.preventDefault();
    if (!resizeRafPending) {
      resizeRafPending = true;
      requestAnimationFrame(() => {
        resizeRafPending = false;
        if (resizeActiveEdge) {
          invoke('pip_resize_move').catch(() => {});
        }
      });
    }
  });
  const endResize = (e) => {
    if (!resizeActiveEdge) return;
    resizeActiveEdge = null;
    resizeRafPending = false;
    try { handle.releasePointerCapture(e.pointerId); } catch (_) {}
    invoke('pip_resize_end').catch(() => {});
  };
  handle.addEventListener('pointerup', endResize);
  handle.addEventListener('pointercancel', endResize);
  handle.addEventListener('lostpointercapture', endResize);
});

btnPlay.onclick = () => {
  if (rtcMode) {
    invoke('pip_toggle_play').catch(() => {});
  } else {
    if (video.paused) video.play().catch(() => {});
    else video.pause();
    syncPlayIcon();
  }
};

btnMute.onclick = () => {
  muted = !muted;
  paintVolume();
  pushVolumeToMain();
  flashOsd(muted ? pipStrings.muted : `${Math.round(vol)}%`);
};

volSlider.oninput = (e) => {
  vol = Math.max(0, Math.min(maxVol, Number(e.target.value) || 0));
  muted = vol === 0;
  paintVolume();
  pushVolumeToMain();
  flashOsd(muted ? pipStrings.muted : `${Math.round(vol)}%`);
};

root.addEventListener('wheel', (e) => {
  if (!wheelVolumeEnabled) return;
  e.preventDefault();
  const cur = muted ? 0 : vol;
  vol = Math.max(0, Math.min(maxVol, cur + (e.deltaY < 0 ? wheelStep : -wheelStep)));
  muted = vol === 0;
  paintVolume();
  pushVolumeToMain();
  flashOsd(muted ? pipStrings.muted : `${Math.round(vol)}%`);
}, { passive: false });

document.getElementById('btnReturn').onclick = () => {
  invoke('close_pip_window', { returnToMain: true, currentTime: rtcMode ? -1 : video.currentTime || -1 }).catch(() => {});
};
document.getElementById('btnClose').onclick = () => {
  invoke('close_pip_window', { returnToMain: false, currentTime: rtcMode ? -1 : video.currentTime || -1 }).catch(() => {});
};

window.addEventListener('keydown', (e) => {
  if (e.code === 'Space' || e.code === 'KeyK') { e.preventDefault(); btnPlay.click(); }
  else if (e.code === 'KeyM') { e.preventDefault(); btnMute.click(); }
  else if (e.code === 'Escape') { e.preventDefault(); document.getElementById('btnReturn').click(); }
});

window.addEventListener('beforeunload', cleanupRtc);

listen('pip-update', (ev) => { if (ev.payload) startStream(ev.payload); });
listen('pip-volume-from-main', (ev) => {
  if (!ev.payload) return;
  const v = Number(ev.payload.volume_percent) || 0;
  if (v > 100) maxVol = 200;
  vol = Math.max(0, Math.min(200, v));
  muted = Boolean(ev.payload.muted);
  paintVolume();
});
listen('pip-play-state', (ev) => {
  mainPaused = Boolean(ev.payload);
  syncPlayIcon();
});

syncPlayIcon();
invoke('get_pip_session').then((sess) => { if (sess) startStream(sess); });
