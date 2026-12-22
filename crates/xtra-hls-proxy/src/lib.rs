pub mod backup_policy;
pub mod dmca;
pub mod live_vod;
pub mod m3u8;
pub mod shadow;

use anyhow::{anyhow, Result};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use parking_lot::RwLock;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;
use url::Url;
use xtra_core::{AdblockLiveStatus, AdblockMode, AppConfig, VodAudioState};
use xtra_twitch::TwitchClient;

use crate::dmca::VodAudioSession;
use crate::live_vod::LiveVodCache;
use crate::m3u8::{
    extract_audio_only_master, filter_master_portrait_and_variants, resolve_url, MasterVariant,
};
use crate::shadow::{
    resolve_clean_swap_backup_master, BackupProbeContext, ChannelShadowState,
    PROXY_FAIL_COOLDOWN, PROXY_TRANSIENT_FAIL_COOLDOWN,
};

const XTRA_APP_ORIGIN: &str = "xtra://app";

fn host_matches_suffix(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn is_allowed_hls_upstream_url(raw: &str, cfg: &AppConfig) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return false;
    }
    let Some(url::Host::Domain(domain)) = parsed.host() else {
        return false;
    };
    let host = domain.to_ascii_lowercase();
    const STATIC_ALLOWED: &[&str] = &[
        "ttvnw.net",
        "jtvnw.net",
        "twitchcdn.net",
        "cloudfront.net",
        "akamaized.net",
        "fastly.net",
        "live-video.net",
        "amazonaws.com",
        "luminous.dev",
        "nadeko.net",
        "cdn-perfprod.com",
        "ttv.lol",
    ];
    if STATIC_ALLOWED.iter().any(|d| host_matches_suffix(&host, d)) {
        return true;
    }
    for p in &cfg.proxies.hls_proxies {
        let tpl = p.url_template.trim();
        if tpl.is_empty() {
            continue;
        }
        let with_scheme = if tpl.starts_with("http://") || tpl.starts_with("https://") {
            tpl.to_string()
        } else {
            format!("https://{tpl}")
        };
        if let Ok(u) = Url::parse(&with_scheme.replace("$channel", "x").replace("{channel}", "x")) {
            if let Some(url::Host::Domain(d)) = u.host() {
                if host_matches_suffix(&host, &d.to_ascii_lowercase()) {
                    return true;
                }
            }
        }
    }
    false
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Clone)]
struct VariantMapping {
    channel: String,
    upstream_url: String,
    is_vod: bool,
    is_live_vod: bool,
    sliding_window: bool,
    is_preview: bool,
    quality_label: String,
    #[allow(dead_code)]
    variant_meta: Option<MasterVariant>,
    last_used_ms: Arc<AtomicU64>,
}

#[derive(Clone)]
pub struct ProxyState {
    pub twitch: Arc<RwLock<TwitchClient>>,
    pub config: Arc<RwLock<AppConfig>>,
    pub status: Arc<RwLock<AdblockLiveStatus>>,
    channel_statuses: Arc<RwLock<HashMap<String, AdblockLiveStatus>>>,
    pub vod_audio: Arc<RwLock<VodAudioState>>,
    variants: Arc<RwLock<HashMap<String, VariantMapping>>>,
    shadows: Arc<RwLock<HashMap<String, Arc<tokio::sync::Mutex<ChannelShadowState>>>>>,
    dmca_sessions: Arc<RwLock<HashMap<String, Arc<VodAudioSession>>>>,
    live_vod_cache: LiveVodCache,
    recovered_vods: Arc<RwLock<HashMap<String, (String, String)>>>,
    /// Lowercase proxy host -> cooldown expiry `Instant` (10 min hard error, 45s transient error).
    failed_proxies: Arc<RwLock<HashMap<String, std::time::Instant>>>,
    active_channel_engine: Arc<RwLock<HashMap<String, String>>>,
    user_time_zone: Arc<RwLock<Option<String>>>,
    /// Isolated HTTP client / connection pool for HLS proxies (Android 1.4.23 `swapProxyConnectionPool`).
    proxy_http: reqwest::Client,
    base_url: String,
}

impl ProxyState {
    fn backup_probe_context(&self, tz_override: Option<&str>) -> BackupProbeContext {
        let cfg = self.config.read().clone();
        let tz = tz_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.user_time_zone.read().clone());
        BackupProbeContext {
            configured_proxies: cfg.proxies.hls_proxies,
            failed_proxies: self.failed_proxies.clone(),
            proxy_fail_cooldown: PROXY_FAIL_COOLDOWN,
            transient_fail_cooldown: PROXY_TRANSIENT_FAIL_COOLDOWN,
            low_latency: cfg.player.low_latency_mode,
            supported_codecs: cfg.player.supported_codecs,
            time_zone_id: tz,
            include_signed_in_fallback: cfg.adblock_mode == AdblockMode::Swap
                && cfg.player.include_token_for_streams,
            proxy_http: self.proxy_http.clone(),
        }
    }

    /// Exact Android 1.4.23 `TvProxyStatus.prewarmReachability` parity:
    /// Pings `/ping` (3s timeout, max once every 10 min per host) on automatic Swap fallback proxies
    /// in the background when a live stream opens so offline proxies never stall a mid-roll break.
    fn prewarm_proxy_reachability(&self, channel: &str, cfg: &AppConfig) {
        if cfg.adblock_mode != AdblockMode::Swap {
            return;
        }
        let tz = self.user_time_zone.read().clone();
        let now = std::time::Instant::now();
        let candidates = backup_policy::build_last_resort_proxy_candidates(
            channel,
            Some(&cfg.player.supported_codecs),
            cfg.player.low_latency_mode,
            &cfg.proxies.hls_proxies,
            &std::collections::HashSet::new(),
            |h| {
                self.failed_proxies
                    .read()
                    .get(&h.trim().to_ascii_lowercase())
                    .map(|until| now < *until)
                    .unwrap_or(false)
            },
            tz.as_deref(),
        );
        let mut seen = std::collections::HashSet::new();
        for cand in candidates {
            let Some(host) = cand.proxy_host.as_deref().map(|h| h.trim().to_ascii_lowercase()) else {
                continue;
            };
            if host.is_empty() || !seen.insert(host.clone()) {
                continue;
            }
            let is_failed = self
                .failed_proxies
                .read()
                .get(&host)
                .map(|until| now < *until)
                .unwrap_or(false);
            if !backup_policy::should_prewarm_host(&host, is_failed) {
                continue;
            }
            let ping_url = Url::parse(&cand.player_type)
                .ok()
                .and_then(|mut u| {
                    u.set_path("/ping");
                    u.set_query(None);
                    Some(u.to_string())
                })
                .unwrap_or_else(|| format!("https://{host}/ping"));
            let client = self.proxy_http.clone();
            let failed_map = self.failed_proxies.clone();
            tokio::spawn(async move {
                let reachable = tokio::time::timeout(
                    Duration::from_millis(backup_policy::REACHABLE_TIMEOUT_MS),
                    client.get(&ping_url).send(),
                )
                .await
                .map(|r| r.is_ok())
                .unwrap_or(false);
                if !reachable {
                    failed_map
                        .write()
                        .insert(host.clone(), std::time::Instant::now() + PROXY_FAIL_COOLDOWN);
                    xtra_core::diag::info(
                        "SWAP",
                        format!("[prewarm] Proxy hors ligne écarté 10m: {host}"),
                    );
                }
            });
        }
    }
}

fn proxy_host_key(raw: &str) -> String {
    raw.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_start_matches("socks5://")
        .trim_start_matches("socks4://")
        .rsplit('@')
        .next()
        .unwrap_or(raw)
        .split('/')
        .next()
        .unwrap_or(raw)
        .to_ascii_lowercase()
}

#[derive(Clone)]
pub struct HlsProxyServer {
    pub port: u16,
    pub state: ProxyState,
}

impl std::fmt::Debug for HlsProxyServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HlsProxyServer")
            .field("port", &self.port)
            .finish()
    }
}

impl HlsProxyServer {
    pub async fn start(twitch: TwitchClient, config: AppConfig) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr: SocketAddr = listener.local_addr()?;
        let port = addr.port();
        let base_url = format!("http://127.0.0.1:{port}");

        let proxy_http = reqwest::Client::builder()
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(120))
            .user_agent("okhttp/4.12.0")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let state = ProxyState {
            twitch: Arc::new(RwLock::new(twitch)),
            config: Arc::new(RwLock::new(config)),
            status: Arc::new(RwLock::new(AdblockLiveStatus::default())),
            channel_statuses: Arc::new(RwLock::new(HashMap::new())),
            vod_audio: Arc::new(RwLock::new(VodAudioState::default())),
            variants: Arc::new(RwLock::new(HashMap::new())),
            shadows: Arc::new(RwLock::new(HashMap::new())),
            dmca_sessions: Arc::new(RwLock::new(HashMap::new())),
            live_vod_cache: Arc::new(RwLock::new(HashMap::new())),
            recovered_vods: Arc::new(RwLock::new(HashMap::new())),
            failed_proxies: Arc::new(RwLock::new(HashMap::new())),
            active_channel_engine: Arc::new(RwLock::new(HashMap::new())),
            user_time_zone: Arc::new(RwLock::new(None)),
            proxy_http,
            base_url,
        };

        let app = Router::new()
            .route("/live/:channel", get(handle_live_master))
            .route("/live-dvr/:channel", get(handle_live_dvr_master))
            .route("/swap-backup/:channel", get(handle_swap_backup_master))
            .route("/vod/:video_id", get(handle_vod_master))
            .route("/recovered-vod/:key", get(handle_recovered_vod_master))
            .route("/variant/:token", get(handle_variant_playlist))
            .route("/hls/live-raw", get(handle_live_raw_playlist))
            .route("/hls/raw", get(handle_raw_playlist))
            .route("/hls/seg", get(handle_segment_proxy))
            .with_state(state.clone());

        tokio::spawn(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!("Local HLS proxy server error: {e}");
            }
        });

        tracing::info!("Local HLS proxy listening on http://127.0.0.1:{port}");
        Ok(Self { port, state })
    }

    pub fn live_url(&self, channel_login: &str, sliding_window: bool) -> String {
        let clean = channel_login.trim().to_lowercase();
        if sliding_window {
            format!("http://127.0.0.1:{}/live/{clean}.m3u8?sliding=1", self.port)
        } else {
            format!("http://127.0.0.1:{}/live/{clean}.m3u8", self.port)
        }
    }

    pub fn preview_live_url(&self, channel_login: &str) -> String {
        let clean = channel_login.trim().to_lowercase();
        format!("http://127.0.0.1:{}/live/{clean}.m3u8?preview=1", self.port)
    }

    pub fn swap_backup_url(&self, channel_login: &str) -> String {
        let clean = channel_login.trim().to_lowercase();
        format!("http://127.0.0.1:{}/swap-backup/{clean}.m3u8", self.port)
    }

    pub fn live_dvr_url(&self, channel_login: &str) -> String {
        let clean = channel_login.trim().to_lowercase();
        format!("http://127.0.0.1:{}/live-dvr/{clean}.m3u8", self.port)
    }

    /// Immediately halt Swap+ background shadow refresh for a channel that is no longer played
    /// (PiP closed, Multi-Stream tile removed, or main player stopped).
    pub async fn stop_channel(&self, channel_login: &str) {
        let clean = channel_login.trim().to_lowercase();
        if clean.is_empty() {
            return;
        }
        self.state.channel_statuses.write().remove(&clean);
        let maybe_arc = { self.state.shadows.read().get(&clean).cloned() };
        if let Some(arc) = maybe_arc {
            let mut st = arc.lock().await;
            let had_shadow = st.bg_loop_running;
            st.bg_stop_requested = true;
            st.bg_generation = st.bg_generation.wrapping_add(1);
            st.bg_loop_running = false;
            st.invalidate_shadow();
            xtra_core::diag::info(
                "ADBLOCK",
                if had_shadow {
                    format!("[{clean}] Proxy canal arrêté (observateur Swap stoppé)")
                } else {
                    format!("[{clean}] Proxy canal libéré")
                },
            );
        }
        // Gently prune idle shadow states untouched for > 15 min so backend RAM stays flat over long sessions
        let mut map = self.state.shadows.write();
        if map.len() > 24 {
            map.retain(|k, arc| {
                if k == &clean {
                    return true;
                }
                match arc.try_lock() {
                    Ok(st) => st.bg_loop_running || st.last_primary_access_at.elapsed().as_secs() < 900,
                    Err(_) => true,
                }
            });
        }
    }

    /// SHA-1 CloudFront Live DVR fallback (exact XtraPlus/Twitch-Guard engine):
    /// finds the live archive VOD even when Twitch GraphQL hides it (Sub-Only or unindexed!).
    /// Returns `(direct_dvr_master_url, duration_secs, created_at_iso, low_res_preview_raw_url)`.
    pub async fn resolve_live_dvr_fallback(
        &self,
        channel_login: &str,
    ) -> Option<(String, u64, Option<String>, Option<String>)> {
        let twitch = self.state.twitch.read().clone();
        let resolved =
            live_vod::resolve_live_vod(&twitch, channel_login, &self.state.live_vod_cache).await?;
        let dvr_url = self.live_dvr_url(channel_login);
        let dur_secs = (resolved.vod_duration_ms / 1000).max(60);
        let created = if resolved.created_at_iso.is_empty() {
            None
        } else {
            Some(resolved.created_at_iso)
        };
        let preview = resolved
            .lowest_preview_url
            .as_deref()
            .map(|u| self.raw_playlist_url(u));
        Some((dvr_url, dur_secs, created, preview))
    }

    pub fn raw_playlist_url(&self, upstream_url: &str) -> String {
        format!(
            "http://127.0.0.1:{}/hls/raw?u={}",
            self.port,
            url::form_urlencoded::byte_serialize(upstream_url.as_bytes()).collect::<String>()
        )
    }

    pub fn vod_url(&self, video_id: &str, seek_preview_url: Option<&str>, preview: bool) -> String {
        let mut qs: Vec<String> = Vec::new();
        if let Some(sp) = seek_preview_url {
            if !sp.is_empty() {
                qs.push(format!(
                    "seek={}",
                    url::form_urlencoded::byte_serialize(sp.as_bytes()).collect::<String>()
                ));
            }
        }
        if preview {
            qs.push("preview=1".to_string());
        }
        if qs.is_empty() {
            format!("http://127.0.0.1:{}/vod/{video_id}.m3u8", self.port)
        } else {
            format!(
                "http://127.0.0.1:{}/vod/{video_id}.m3u8?{}",
                self.port,
                qs.join("&")
            )
        }
    }

    pub async fn fetch_recoverable_vods(
        &self,
        channel_login: &str,
    ) -> Result<Vec<live_vod::RecoveredStreamEntry>, String> {
        let twitch = self.state.twitch.read().clone();
        live_vod::fetch_unlisted_streams(&twitch, channel_login).await
    }

    pub async fn resolve_recoverable_vod(
        &self,
        channel_login: &str,
        entry: live_vod::RecoveredStreamEntry,
        cancel: Arc<AtomicBool>,
    ) -> Option<live_vod::RecoveredVodResult> {
        let http = self.state.twitch.read().http().clone();
        let (base_dir, master_m3u8, quality_count) = live_vod::probe_recoverable_vod(
            &http,
            channel_login,
            &entry.stream_id,
            entry.start_epoch_sec,
            cancel,
        )
        .await?;
        let key = format!(
            "{}_{}",
            channel_login.trim().to_lowercase(),
            entry.stream_id.trim()
        );
        let base_url = format!("{base_dir}/master.m3u8");
        {
            let mut map = self.state.recovered_vods.write();
            if map.len() >= 16 {
                map.clear();
            }
            map.insert(key.clone(), (base_url, master_m3u8));
        }
        let master_url = format!("http://127.0.0.1:{}/recovered-vod/{key}.m3u8", self.port);
        Some(live_vod::RecoveredVodResult {
            entry,
            base_dir,
            master_url,
            quality_count,
        })
    }

    /// Exact XtraPlus `TvProxyStatus.check` parity: calls `https://<host>/ping` with 3.5s timeout.
    /// Treats any JSON containing `"online"` (including `as.luminous.dev`'s `{"online": false}`) as online!
    pub async fn ping_hls_proxy(&self, url_template: &str) -> Result<(u64, bool), String> {
        let host = proxy_host_key(url_template);
        if host.is_empty() {
            return Err("URL vide".into());
        }
        let scheme = if url_template.trim().starts_with("http://") {
            "http"
        } else {
            "https"
        };
        let ping_url = format!("{scheme}://{host}/ping");
        let t0 = std::time::Instant::now();
        let http = self.state.twitch.read().http().clone();
        let resp = http
            .get(&ping_url)
            .timeout(Duration::from_millis(3500))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "Timeout".to_string()
                } else {
                    "Offline".to_string()
                }
            })?;
        let status = resp.status();
        let ms = t0.elapsed().as_millis() as u64;
        let body = resp.text().await.unwrap_or_default();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
            if !v["online"].is_null() {
                self.state.failed_proxies.write().remove(&host);
                return Ok((ms, true));
            }
        }
        if status.is_success() || status.as_u16() == 404 {
            // Reachable proxy server even if custom proxy does not implement `/ping`
            self.state.failed_proxies.write().remove(&host);
            Ok((ms, status.is_success()))
        } else {
            Err(format!("HTTP {}", status.as_u16()))
        }
    }

    pub async fn test_net_proxy(&self, proxy_url: &str) -> Result<u64, String> {
        let trimmed = proxy_url.trim();
        if trimmed.is_empty() {
            return Err("Empty proxy URL".into());
        }
        let twitch = self.state.twitch.read().clone();
        let proxied = twitch
            .with_network_proxy(trimmed, 4000)
            .map_err(|e| e.to_string())?;
        let t0 = std::time::Instant::now();
        let resp = proxied
            .http()
            .head("https://usher.ttvnw.net/")
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    "Timeout".to_string()
                } else {
                    format!("Offline ({e})")
                }
            })?;
        let ms = t0.elapsed().as_millis() as u64;
        let code = resp.status().as_u16();
        // Usher returns 404/403/200 on `/` — any HTTP reply from Twitch confirms the proxy tunnel works!
        if code < 500 || code == 503 {
            self.state.failed_proxies.write().remove(&proxy_host_key(trimmed));
            Ok(ms)
        } else {
            Err(format!("HTTP {code}"))
        }
    }

    pub fn failed_proxy_hosts(&self) -> Vec<String> {
        let now = std::time::Instant::now();
        let mut map = self.state.failed_proxies.write();
        map.retain(|_, until| now < *until);
        map.keys().cloned().collect()
    }

    pub async fn test_hls_proxy(&self, url_template: &str, channel: &str) -> Result<(u64, usize), String> {
        let ch = if channel.trim().is_empty() {
            "sardoche"
        } else {
            channel.trim()
        };
        let cfg = self.state.config.read().clone();
        let url = expand_hls_proxy_template(
            url_template,
            &ch.to_lowercase(),
            &cfg.player.supported_codecs,
            cfg.player.low_latency_mode,
        );
        let t0 = std::time::Instant::now();
        let http = self.state.twitch.read().http().clone();
        let resp = http
            .get(&url)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let body = resp.text().await.map_err(|e| e.to_string())?;
        let ms = t0.elapsed().as_millis() as u64;
        if status.is_success() && body.contains("#EXTM3U") {
            let variants = body.lines().filter(|l| l.starts_with("#EXT-X-STREAM-INF:")).count();
            Ok((ms, variants))
        } else {
            Err(format!("HTTP {} ({}ms)", status.as_u16(), ms))
        }
    }

    pub fn update_config(&self, cfg: AppConfig) {
        *self.state.config.write() = cfg;
    }

    pub fn update_twitch(&self, client: TwitchClient) {
        *self.state.twitch.write() = client;
    }

    pub fn live_status(&self) -> AdblockLiveStatus {
        self.state.status.read().clone()
    }

    pub fn channel_live_status(&self, channel_login: &str) -> AdblockLiveStatus {
        let clean = channel_login.trim().to_lowercase();
        if let Some(st) = self.state.channel_statuses.read().get(&clean) {
            return st.clone();
        }
        let cfg = self.state.config.read().clone();
        let engine = self
            .state
            .active_channel_engine
            .read()
            .get(&clean)
            .cloned()
            .unwrap_or_else(|| cfg.adblock_mode.short_label().to_string());
        let (clk_ok, clk_off) = current_twitch_clock_offset();
        AdblockLiveStatus {
            active: cfg.adblock_mode != AdblockMode::Off || cfg.proxies.net_proxy_enabled,
            engine_name: engine,
            twitch_clock_calibrated: clk_ok,
            twitch_clock_offset_ms: clk_off,
            ..Default::default()
        }
    }

    pub fn vod_audio_state(&self) -> VodAudioState {
        self.state.vod_audio.read().clone()
    }
}

#[derive(Deserialize, Default)]
struct LiveQuery {
    sliding: Option<u8>,
    preview: Option<u8>,
    audio_only: Option<u8>,
}

#[derive(Deserialize, Default)]
struct VodQuery {
    seek: Option<String>,
    audio_only: Option<u8>,
    preview: Option<u8>,
}

#[derive(Deserialize)]
struct RawUrlQuery {
    u: String,
    ll: Option<u8>,
    backup: Option<u8>,
    ch: Option<String>,
    idx: Option<usize>,
    key: Option<String>,
}

#[derive(Deserialize)]
struct SwapBackupQuery {
    idx: Option<usize>,
    failed: Option<String>,
    code: Option<u16>,
    reset: Option<u8>,
    max_h: Option<u32>,
    tz: Option<String>,
}

async fn handle_live_master(
    State(state): State<ProxyState>,
    Path(raw_channel): Path<String>,
    Query(query): Query<LiveQuery>,
) -> Response {
    let channel = raw_channel
        .trim_end_matches(".m3u8")
        .trim()
        .to_lowercase();
    let sliding = query.sliding.unwrap_or(0) != 0;
    let is_preview = query.preview.unwrap_or(0) != 0;
    let is_audio_only = query.audio_only.unwrap_or(0) != 0;
    let cfg = state.config.read().clone();
    let twitch = state.twitch.read().clone();

    // Hover preview path: exact XtraPlus Android `TvPreviewSource.kt` parity!
    // Step 1: connected `web/popout` (instant single request, avoids anonymous-only IP ad bursts).
    // Step 2: compact direct-only VAFT 2026 anonymous probing (5 candidates, #1 alone then pairs of 2,
    //         session X-Device-Id, direct winner promotion — NEVER touches public proxies while browsing!).
    // Step 3: connected `web/site` fallback for subscriber-only / restricted channels.
    if is_preview {
        let t0 = std::time::Instant::now();
        let preview_max_h: Option<u32> = Some(480);
        let probe_timeout = Duration::from_millis(2_200);
        let mut fallback_single: Option<(String, String, u32)> = None;
        let mut saw_404 = false;

        // Step 1: connected `web/popout` first when signed in with web token
        if cfg.player.include_token_for_streams && twitch.has_web_token() {
            match tokio::time::timeout(
                probe_timeout,
                fetch_usher_master(&twitch, &channel, "web", "popout", false, true, "avc1", true),
            )
            .await
            {
                Ok(Ok((m_url, raw_m))) => {
                    if let Some((filtered, chosen)) =
                        m3u8::pick_classic_swap_variant(&m_url, &raw_m, preview_max_h)
                    {
                        let single = build_single_variant_preview_master(
                            &state.base_url,
                            &m_url,
                            &filtered,
                            &chosen,
                        );
                        let is_clean = match twitch
                            .stream_http()
                            .get(&chosen.url)
                            .timeout(probe_timeout)
                            .send()
                            .await
                        {
                            Ok(r) if r.status().is_success() => r
                                .text()
                                .await
                                .map(|b| m3u8::is_backup_media_playlist_clean(&chosen.url, &b))
                                .unwrap_or(false),
                            _ => false,
                        };
                        if is_clean {
                            xtra_core::diag::info(
                                "PREVIEW",
                                format!(
                                    "[{channel}] Aperçu {}p sans pub via web/popout [connecté] ({}ms)",
                                    chosen.height,
                                    t0.elapsed().as_millis()
                                ),
                            );
                            return m3u8_response(single);
                        }
                        fallback_single = Some((single, "web/popout".to_string(), chosen.height));
                    }
                }
                Ok(Err(e)) if e.to_string().contains("HTTP 404") => {
                    saw_404 = true;
                }
                _ => {}
            }
        }

        if saw_404 {
            return cors_error(StatusCode::NOT_FOUND, "Channel offline".into());
        }

        // Step 2: fast anonymous direct probing (#1 alone, then pairs of 2, zero public proxies!)
        let winner = backup_policy::current_winner(backup_policy::BackupEngine::ClassicSwap);
        let anon_cands = backup_policy::build_preview_anonymous_candidates(
            winner.as_ref().map(|(k, p)| (k.as_str(), *p)),
        );
        let first_reachable: Arc<parking_lot::Mutex<Option<(String, String, u32)>>> =
            Arc::new(parking_lot::Mutex::new(fallback_single));
        let saw_404_flag = Arc::new(AtomicBool::new(false));

        let tw_p = twitch.clone();
        let ch_p = channel.clone();
        let base_p = state.base_url.clone();
        let reach_p = first_reachable.clone();
        let flag_404 = saw_404_flag.clone();

        let matched = backup_policy::probe_candidates(
            anon_cands,
            true,
            backup_policy::PAIR_PRIORITY_GRACE_MS,
            move |cand| {
                let tw = tw_p.clone();
                let ch = ch_p.clone();
                let base_url = base_p.clone();
                let reach = reach_p.clone();
                let f404 = flag_404.clone();
                async move {
                    let res: Result<Option<(String, u32)>, _> =
                        tokio::time::timeout(probe_timeout, async {
                            let tok = tw
                                .fetch_stream_playback_token_ex(
                                    &ch,
                                    &cand.platform,
                                    &cand.player_type,
                                    cand.use_android_client(),
                                    false,
                                    cand.client_id_override.as_deref(),
                                    None,
                                )
                                .await
                                .ok()?;
                            let m_url = TwitchClient::build_usher_backup_live_url(
                                &ch,
                                &tok,
                                "avc1",
                                &cand.platform,
                            )
                            .ok()?;
                            let m_resp = tw.stream_http().get(&m_url).send().await.ok()?;
                            if m_resp.status().as_u16() == 404 {
                                f404.store(true, Ordering::Relaxed);
                                return None;
                            }
                            if !m_resp.status().is_success() {
                                return None;
                            }
                            let raw_m = m_resp.text().await.ok()?;
                            let (filtered, chosen) =
                                m3u8::pick_classic_swap_variant(&m_url, &raw_m, preview_max_h)?;
                            let single = build_single_variant_preview_master(
                                &base_url,
                                &m_url,
                                &filtered,
                                &chosen,
                            );
                            let v_resp = tw.stream_http().get(&chosen.url).send().await.ok()?;
                            if !v_resp.status().is_success() {
                                return None;
                            }
                            let body = v_resp.text().await.ok()?;
                            let is_clean = m3u8::is_backup_media_playlist_clean(&chosen.url, &body);
                            {
                                let mut slot = reach.lock();
                                if slot.is_none() {
                                    *slot = Some((single.clone(), cand.log_label(), chosen.height));
                                }
                            }
                            if is_clean {
                                Some((single, chosen.height))
                            } else {
                                None
                            }
                        })
                        .await;
                    res.ok().flatten()
                }
            },
        )
        .await;

        if let Some((cand, (single, h))) = matched {
            xtra_core::diag::info(
                "PREVIEW",
                format!(
                    "[{channel}] Aperçu {}p sans pub via {} [okhttp/anon] ({}ms)",
                    h,
                    cand.log_label(),
                    t0.elapsed().as_millis()
                ),
            );
            return m3u8_response(single);
        }

        if let Some((single, lbl, h)) = first_reachable.lock().take() {
            xtra_core::diag::info(
                "PREVIEW",
                format!(
                    "[{channel}] Aperçu {}p fallback via {lbl} ({}ms)",
                    h,
                    t0.elapsed().as_millis()
                ),
            );
            return m3u8_response(single);
        }

        if saw_404_flag.load(Ordering::Relaxed) {
            return cors_error(StatusCode::NOT_FOUND, "Channel offline".into());
        }

        // Step 3: subscriber-only / restricted channel fallback via connected `web/site`
        if cfg.player.include_token_for_streams && twitch.has_web_token() {
            if let Ok(Ok((m_url, raw_m))) = tokio::time::timeout(
                probe_timeout,
                fetch_usher_master(&twitch, &channel, "web", "site", false, true, "avc1", true),
            )
            .await
            {
                if let Some((filtered, chosen)) =
                    m3u8::pick_classic_swap_variant(&m_url, &raw_m, preview_max_h)
                {
                    let single = build_single_variant_preview_master(
                        &state.base_url,
                        &m_url,
                        &filtered,
                        &chosen,
                    );
                    return m3u8_response(single);
                }
            }
        }

        xtra_core::diag::error(
            "PREVIEW",
            format!("[{channel}] Aperçu live indisponible ({}ms)", t0.elapsed().as_millis()),
        );
        return cors_error(StatusCode::BAD_GATEWAY, "Preview unavailable".into());
    }

    // Reset visible adblock status header for new stream open (and clear stale per-channel status!)
    state.channel_statuses.write().remove(&channel);
    {
        let mut st = state.status.write();
        st.active = cfg.adblock_mode != AdblockMode::Off;
        st.engine_name = cfg.adblock_mode.short_label().to_string();
        st.in_ad_break = false;
        st.swap_needs_backup = false;
        st.live_vod_active = false;
        st.ad_roll_type.clear();
        st.shadow_source_label.clear();
        st.current_ad_index = 0;
        st.total_ads_in_break = 0;
        st.ad_total_secs = 0;
        st.ad_remaining_secs = 0;
        st.ad_progress_pct = 0;
        st.max_source_label.clear();
        st.max_source_codec.clear();
        st.ad_start_wall_ms = 0;
        st.ad_end_wall_ms = 0;
        st.prefetch_segments = 0;
    }

    // Mode 1: Adblock (VOD) — Exact XtraPlus TvExperimentalAdblock SHA-1 CloudFront live index-dvr.m3u8!
    if cfg.adblock_mode == AdblockMode::Vod {
        if let Some(resolved) =
            live_vod::resolve_live_vod(&twitch, &channel, &state.live_vod_cache).await
        {
            let (filtered, variants) =
                filter_master_portrait_and_variants(&resolved.base_url, &resolved.master_m3u8);
            xtra_core::diag::info(
                "ADBLOCK",
                format!(
                    "[{channel}] Mode VOD actif (CloudFront SHA-1) · {} pistes · sliding={sliding}",
                    variants.len()
                ),
            );
            let rewritten = rewrite_master_to_proxy(
                &state,
                &format!("livevod_{channel}"),
                &resolved.base_url,
                &filtered,
                &variants,
                true,
                true,
                sliding,
                is_preview,
            );
            let (clk_ok, clk_off) = current_twitch_clock_offset();
            let top_vod_variant = variants
                .iter()
                .max_by_key(|v| (v.height as u64, v.bandwidth));
            state
                .active_channel_engine
                .write()
                .insert(channel.clone(), "VOD".to_string());
            let vod_snapshot = {
                let mut st = state.status.write();
                st.active = true;
                st.engine_name = "VOD".to_string();
                st.live_vod_active = true;
                st.in_ad_break = false;
                st.swap_needs_backup = false;
                st.shadow_source_label = "VOD".to_string();
                st.twitch_clock_calibrated = clk_ok;
                st.twitch_clock_offset_ms = clk_off;
                if let Some(tv) = top_vod_variant {
                    st.max_source_label = tv.label();
                    st.max_source_codec = tv.video_codec_family().to_string();
                }
                st.clone()
            };
            state
                .channel_statuses
                .write()
                .insert(channel.clone(), vod_snapshot);
            return m3u8_response(rewritten);
        }
        xtra_core::diag::warn(
            "ADBLOCK",
            format!("[{channel}] Mode VOD indisponible (pas d'archive live) -> repli Swap normal"),
        );
        tracing::info!(
            "Adblock (VOD) unavailable for {channel}, falling back cleanly to Swap normal"
        );
        state.status.write().engine_name = "Swap".to_string();
    }

    // AdblockMode::Proxy — try configured built-in & custom HLS playlist proxies in priority order
    // with 10-minute offline cooldown (exact XtraPlus TvProxyStatus parity) + automatic Swap+ relay!
    let mut proxy_override: Option<(String, String, String)> = None;
    if cfg.adblock_mode == AdblockMode::Proxy {
        let enabled_proxies: Vec<(String, String)> = cfg
            .proxies
            .hls_proxies
            .iter()
            .filter(|p| p.enabled && !p.url_template.trim().is_empty())
            .map(|p| {
                let lbl = if p.name.trim().is_empty() {
                    proxy_host_key(&p.url_template)
                } else {
                    p.name.trim().to_string()
                };
                (lbl, p.url_template.trim().to_string())
            })
            .collect();

        // Filter out proxies that are currently in cooldown; if ALL are in cooldown, clear once to self-heal!
        let now = std::time::Instant::now();
        let active_candidates: Vec<(String, String)> = {
            let mut failed = state.failed_proxies.write();
            failed.retain(|_, until| now < *until);
            let fresh: Vec<_> = enabled_proxies
                .iter()
                .filter(|(_, tpl)| !failed.contains_key(&proxy_host_key(tpl)))
                .cloned()
                .collect();
            if fresh.is_empty() && !enabled_proxies.is_empty() {
                for (_, tpl) in &enabled_proxies {
                    failed.remove(&proxy_host_key(tpl));
                }
                enabled_proxies.clone()
            } else {
                fresh
            }
        };

        let proxy_to = Duration::from_millis(cfg.proxies.net_proxy_timeout_ms.clamp(1500, 5_000) as u64);
        for (lbl, tpl) in &active_candidates {
            let host_key = proxy_host_key(tpl);
            let proxy_url = expand_hls_proxy_template(
                tpl,
                &channel,
                &cfg.player.supported_codecs,
                cfg.player.low_latency_mode,
            );
            let t0 = std::time::Instant::now();
            match twitch.http().get(&proxy_url).timeout(proxy_to).send().await {
                Ok(resp) if resp.status().is_success() => {
                    if let Ok(body) = resp.text().await {
                        if body.contains("#EXTM3U") {
                            let ms = t0.elapsed().as_millis();
                            state.failed_proxies.write().remove(&host_key);
                            xtra_core::diag::info(
                                "ADBLOCK",
                                format!("[{channel}] Proxy HLS OK · {lbl} ({ms}ms)"),
                            );
                            proxy_override = Some((proxy_url, body, lbl.clone()));
                            break;
                        }
                    }
                    state.failed_proxies.write().insert(host_key, std::time::Instant::now() + PROXY_FAIL_COOLDOWN);
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    // 404 may simply mean offline channel, don't blacklist proxy on 404; cooldown on 403/5xx!
                    if code != 404 {
                        let dur = if matches!(code, 429 | 502 | 503 | 504) {
                            PROXY_TRANSIENT_FAIL_COOLDOWN
                        } else {
                            PROXY_FAIL_COOLDOWN
                        };
                        state.failed_proxies.write().insert(host_key, std::time::Instant::now() + dur);
                    }
                    xtra_core::diag::warn(
                        "ADBLOCK",
                        format!("[{channel}] Proxy HLS échec HTTP {code} · {lbl}"),
                    );
                }
                Err(e) => {
                    state.failed_proxies.write().insert(host_key, std::time::Instant::now() + PROXY_TRANSIENT_FAIL_COOLDOWN);
                    xtra_core::diag::warn(
                        "ADBLOCK",
                        format!("[{channel}] Proxy HLS hors ligne/timeout · {lbl} ({e}) — cooldown 45s"),
                    );
                }
            }
        }
    }

    // Optional HTTP/HTTPS/SOCKS5 network proxy list (exact XtraPlus StreamProxy parity: routes token + Usher master only!)
    let mut active_net_proxy_label: Option<String> = None;
    let effective_twitch = if proxy_override.is_none() && cfg.proxies.net_proxy_enabled {
        let mut net_urls: Vec<(String, String)> = cfg
            .proxies
            .net_proxies
            .iter()
            .filter(|p| p.enabled && !p.host.trim().is_empty())
            .map(|p| {
                let lbl = if p.name.trim().is_empty() {
                    format!("{}:{}", p.host, p.port)
                } else {
                    p.name.clone()
                };
                (lbl, p.to_proxy_url())
            })
            .filter(|(_, u)| !u.is_empty())
            .collect();
        if net_urls.is_empty() && !cfg.proxies.net_proxy_url.trim().is_empty() {
            net_urls.push((cfg.proxies.net_proxy_url.trim().to_string(), cfg.proxies.net_proxy_url.trim().to_string()));
        }
        let now = std::time::Instant::now();
        let chosen_net = {
            let mut failed = state.failed_proxies.write();
            failed.retain(|_, until| now < *until);
            net_urls
                .iter()
                .find(|(_, u)| !failed.contains_key(&proxy_host_key(u)))
                .or_else(|| net_urls.first())
                .cloned()
        };
        if let Some((lbl, net_url)) = chosen_net {
            match twitch.with_network_proxy(&net_url, cfg.proxies.net_proxy_timeout_ms) {
                Ok(proxied_tw) => {
                    xtra_core::diag::info(
                        "ADBLOCK",
                        format!("[{channel}] Proxy réseau configuré · {lbl} (token/master)"),
                    );
                    active_net_proxy_label = Some(lbl);
                    proxied_tw
                }
                Err(e) => {
                    xtra_core::diag::warn("ADBLOCK", format!("[{channel}] Proxy réseau invalide ({e}), fallback direct"));
                    twitch.clone()
                }
            }
        } else {
            twitch.clone()
        }
    } else {
        twitch.clone()
    };

    // Fetch live master playlist via Usher v2 (unless an HLS proxy already answered cleanly)
    let (codecs, primary_player_type) = match cfg.adblock_mode {
        AdblockMode::Swap | AdblockMode::Vod => (cfg.player.supported_codecs.as_str(), "popout"),
        AdblockMode::Off | AdblockMode::Proxy => (cfg.player.supported_codecs.as_str(), "site"),
    };

    let mut resolved_engine_label = match cfg.adblock_mode {
        AdblockMode::Swap => "Swap".to_string(),
        AdblockMode::Vod => "Swap (fallback VOD)".to_string(),
        AdblockMode::Proxy => "Proxy (fallback Swap)".to_string(),
        AdblockMode::Off => "Disabled".to_string(),
    };

    let (master_url, raw_master) = if let Some((purl, pbody, plbl)) = proxy_override {
        resolved_engine_label = format!("Proxy HLS · {plbl}");
        (purl, pbody)
    } else {
        let fast_bread = cfg.player.low_latency_mode;
        let t_usher = std::time::Instant::now();
        let master_res = fetch_usher_master(
            &effective_twitch,
            &channel,
            "web",
            primary_player_type,
            false,
            cfg.player.include_token_for_streams,
            codecs,
            fast_bread,
        )
        .await;

        match master_res {
            Ok(pair) => {
                if let Some(ref nlbl) = active_net_proxy_label {
                    let ms = t_usher.elapsed().as_millis();
                    xtra_core::diag::info(
                        "ADBLOCK",
                        format!("[{channel}] Proxy réseau OK · {nlbl} ({ms}ms)"),
                    );
                    resolved_engine_label = match cfg.adblock_mode {
                        AdblockMode::Off => format!("Direct + Network Proxy · {nlbl}"),
                        AdblockMode::Proxy => format!("Network Proxy · {nlbl}"),
                        _ => format!("{} + Network Proxy · {nlbl}", resolved_engine_label),
                    };
                }
                pair
            }
            Err(e1) => {
                if e1.to_string().contains("HTTP 404") {
                    xtra_core::diag::info("HLS", format!("[{channel}] Chaîne hors ligne (Usher 404)"));
                    return cors_error(StatusCode::NOT_FOUND, "Channel offline".into());
                }
                if let Some(ref nlbl) = active_net_proxy_label {
                    xtra_core::diag::warn(
                        "ADBLOCK",
                        format!("[{channel}] Proxy réseau échec · {nlbl} ({e1}) -> fallback direct"),
                    );
                }
                // Fallback to direct web/site
                match fetch_usher_master(
                    &twitch,
                    &channel,
                    "web",
                    "site",
                    false,
                    cfg.player.include_token_for_streams,
                    codecs,
                    fast_bread,
                )
                .await
                {
                    Ok(pair) => pair,
                    Err(e) => {
                        if e.to_string().contains("HTTP 404") {
                            xtra_core::diag::info("HLS", format!("[{channel}] Chaîne hors ligne (Usher 404)"));
                            return cors_error(StatusCode::NOT_FOUND, "Channel offline".into());
                        }
                        tracing::error!("Failed to load live master for {channel}: {e}");
                        return cors_error(StatusCode::BAD_GATEWAY, format!("Stream error: {e}"));
                    }
                }
            }
        }
    };

    record_twitch_server_time_from_playlist(&raw_master);
    let (clk_ok, clk_off) = current_twitch_clock_offset();
    state
        .active_channel_engine
        .write()
        .insert(channel.clone(), resolved_engine_label.clone());
    {
        let mut s = state.status.write();
        s.engine_name = resolved_engine_label.clone();
        s.active = cfg.adblock_mode != AdblockMode::Off || active_net_proxy_label.is_some();
        s.twitch_clock_calibrated = clk_ok;
        s.twitch_clock_offset_ms = clk_off;
        s.shadow_source_label.clear();
    }

    let (filtered_master, variants) = if is_audio_only {
        match extract_audio_only_master(&master_url, &raw_master) {
            Some(pair) => {
                xtra_core::diag::info(
                    "HLS",
                    format!("[{channel}] Live master AUDIO ONLY OK · 0% décodage vidéo GPU"),
                );
                pair
            }
            None => {
                xtra_core::diag::warn(
                    "HLS",
                    format!("[{channel}] Piste audio_only absente du manifeste -> repli standard"),
                );
                filter_master_portrait_and_variants(&master_url, &raw_master)
            }
        }
    } else {
        filter_master_portrait_and_variants(&master_url, &raw_master)
    };

    let top_variant = variants
        .iter()
        .max_by_key(|v| (v.height as u64, v.bandwidth));
    let top_desc = top_variant
        .map(|v| format!("{} ({})", v.label(), v.video_codec_family()))
        .unwrap_or_else(|| "none".to_string());
    if let Some(tv) = top_variant {
        let mut st = state.status.write();
        st.max_source_label = tv.label();
        st.max_source_codec = tv.video_codec_family().to_string();
    }
    {
        let snapshot = {
            let mut st = state.status.write();
            st.live_vod_active = false;
            st.clone()
        };
        state
            .channel_statuses
            .write()
            .insert(channel.clone(), snapshot);
    }
    xtra_core::diag::info(
        "ADBLOCK",
        format!(
            "[{channel}] Live master OK · mode={:?} · player=web/{primary_player_type} · codecs={codecs} · pistes={} · max={top_desc}",
            cfg.adblock_mode,
            variants.len()
        ),
    );

    // If Adblock is Off, proxy only the media playlist URLs through `/hls/live-raw` (prevents 403 on Origin: tauri.localhost!)
    if cfg.adblock_mode == AdblockMode::Off {
        let proxied = rewrite_master_to_live_raw(
            &state.base_url,
            &master_url,
            &filtered_master,
            cfg.player.low_latency_mode,
        );
        return m3u8_response(proxied);
    }

    // Reset per-channel shadow state cleanly on fresh stream open + background proxy reachability pre-warm!
    state.prewarm_proxy_reachability(&channel, &cfg);
    {
        let shadow_arc = {
            let mut map = state.shadows.write();
            map.entry(channel.clone())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(ChannelShadowState::new(&channel))))
                .clone()
        };
        let top_var = variants.iter().max_by_key(|v| v.bandwidth).cloned();
        let mut st = shadow_arc.lock().await;
        st.window.reset();
        st.bg_stop_requested = false;
        st.last_primary_access_at = std::time::Instant::now();
        st.in_ad_break = false;
        st.swap_needs_backup = false;
        st.swap_backup_locked = false;
        st.geo_blocked_proxies.clear();
        st.failed_candidates_this_break.clear();
        st.active_backup_candidate_key = None;
        st.active_backup_is_proxy = false;
        st.active_backup_proxy_host = None;
        st.checked_first_playlist = false;
        st.consecutive_warm_failures = 0;
        st.warm_backoff_until = None;
        st.last_quality_align_at = None;
        st.continuity_floor = shadow::ContinuityFloor::default();
        st.ad_times_cache.clear();
        if let Some(tv) = top_var {
            if tv.height > 0 {
                st.target_height = tv.height;
            }
            st.primary_variant_meta = Some(tv);
        }
        drop(st);
    }

    // Rewrite each variant URI to point to `/variant/:token.m3u8` so our proxy intercepts
    // every media playlist refresh (Zero segment proxying on live!).
    let rewritten = rewrite_master_to_proxy(
        &state,
        &channel,
        &master_url,
        &filtered_master,
        &variants,
        false,
        false,
        sliding,
        is_preview,
    );

    m3u8_response(rewritten)
}

async fn handle_live_dvr_master(
    State(state): State<ProxyState>,
    Path(raw_channel): Path<String>,
    Query(query): Query<LiveQuery>,
) -> Response {
    let channel = raw_channel
        .trim_end_matches(".m3u8")
        .trim()
        .to_lowercase();
    let is_audio_only = query.audio_only.unwrap_or(0) != 0;
    let twitch = state.twitch.read().clone();
    let Some(resolved) =
        live_vod::resolve_live_vod(&twitch, &channel, &state.live_vod_cache).await
    else {
        xtra_core::diag::warn("DVR", format!("[{channel}] Live DVR SHA-1 introuvable sur CloudFront"));
        return cors_error(
            StatusCode::NOT_FOUND,
            "No CloudFront live DVR archive available for channel".into(),
        );
    };
    let (filtered, variants) = if is_audio_only {
        extract_audio_only_master(&resolved.base_url, &resolved.master_m3u8)
            .unwrap_or_else(|| filter_master_portrait_and_variants(&resolved.base_url, &resolved.master_m3u8))
    } else {
        filter_master_portrait_and_variants(&resolved.base_url, &resolved.master_m3u8)
    };
    xtra_core::diag::info(
        "DVR",
        format!("[{channel}] Live DVR SHA-1 prêt · {} pistes", variants.len()),
    );
    // is_vod=true, is_live_vod=false -> preserves `#EXT-X-PLAYLIST-TYPE:EVENT` for full [0..duration] DVR rewind!
    let rewritten = rewrite_master_to_proxy(
        &state,
        &format!("dvr_{channel}"),
        &resolved.base_url,
        &filtered,
        &variants,
        true,
        false,
        false,
        false,
    );
    m3u8_response(rewritten)
}

async fn handle_swap_backup_master(
    State(state): State<ProxyState>,
    Path(raw_channel): Path<String>,
    Query(query): Query<SwapBackupQuery>,
) -> Response {
    let channel = raw_channel
        .trim_end_matches(".m3u8")
        .trim()
        .to_lowercase();
    let _legacy_idx = query.idx.unwrap_or(0);
    if let Some(ref tz) = query.tz {
        let trimmed = tz.trim();
        if !trimmed.is_empty() {
            *state.user_time_zone.write() = Some(trimmed.to_string());
        }
    }
    let twitch = state.twitch.read().clone();
    let probe_ctx = state.backup_probe_context(query.tz.as_deref());
    let shadow_arc = {
        let mut map = state.shadows.write();
        map.entry(channel.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(ChannelShadowState::new(&channel))))
            .clone()
    };

    let (failed_set, geo_blocked, is_midroll) = {
        let mut st = shadow_arc.lock().await;
        if query.reset.unwrap_or(0) != 0 {
            st.failed_candidates_this_break.clear();
        }
        if let Some(ref fk) = query.failed {
            let clean_fk = fk.trim();
            if !clean_fk.is_empty() {
                st.failed_candidates_this_break.insert(clean_fk.to_string());
                if st.active_backup_candidate_key.as_deref() == Some(clean_fk)
                    && st.active_backup_is_proxy
                {
                    if let Some(ref h) = st.active_backup_proxy_host {
                        // HTTP 410 means an ad slipped into the proxy stream (skip for this break only);
                        // playback/network HTTP errors classify via 1.4.22 `record_fallback_proxy_failure`.
                        let http_code = query.code.unwrap_or(0);
                        if http_code != 410 {
                            let mut new_geo = Vec::new();
                            probe_ctx.record_fallback_proxy_failure(h, http_code, &mut new_geo);
                            for gh in new_geo {
                                st.geo_blocked_proxies.insert(gh);
                            }
                        }
                    }
                }
            }
        }
        let midroll = st.ad_roll_type.eq_ignore_ascii_case("midroll");
        (
            st.failed_candidates_this_break.clone(),
            st.geo_blocked_proxies.clone(),
            midroll,
        )
    };

    let t0 = std::time::Instant::now();
    let status_ref = state.status.clone();
    let ch_statuses_ref = state.channel_statuses.clone();
    let ch_key = channel.clone();
    let (resolved_opt, new_geo_blocked) = resolve_clean_swap_backup_master(
        &twitch,
        &channel,
        &probe_ctx,
        &failed_set,
        &geo_blocked,
        query.max_h,
        is_midroll,
        move |probing_lbl| {
            let mut st = status_ref.write();
            match probing_lbl {
                Some(lbl) => {
                    st.is_probing = true;
                    st.probing_source_label = lbl.to_string();
                }
                None => {
                    st.is_probing = false;
                    st.probing_source_label.clear();
                }
            }
            let snap = st.clone();
            drop(st);
            let mut ch_map = ch_statuses_ref.write();
            if let Some(entry) = ch_map.get_mut(&ch_key) {
                entry.is_probing = snap.is_probing;
                entry.probing_source_label = snap.probing_source_label;
            } else {
                ch_map.insert(ch_key.clone(), snap);
            }
        },
    )
    .await;

    {
        let mut st = shadow_arc.lock().await;
        for h in new_geo_blocked {
            st.geo_blocked_proxies.insert(h);
        }
        if let Some(ref resolved) = resolved_opt {
            st.active_backup_candidate_key = Some(resolved.candidate_key.clone());
            st.active_backup_is_proxy = resolved.is_proxy;
            st.active_backup_proxy_host = resolved.proxy_host.clone();
        } else {
            st.active_backup_candidate_key = None;
            st.active_backup_is_proxy = false;
            st.active_backup_proxy_host = None;
        }
    }

    match resolved_opt {
        Some(resolved) => {
            xtra_core::diag::info(
                "SWAP",
                format!(
                    "[{channel}] Backup prêt (key={}): {} ({}ms) -> /hls/live-raw (surveillé)",
                    resolved.candidate_key,
                    resolved.source_label,
                    t0.elapsed().as_millis()
                ),
            );
            {
                let mut st = state.status.write();
                st.shadow_source_label = resolved.source_label.clone();
                st.is_probing = false;
                st.probing_source_label.clear();
                let mut ch_map = state.channel_statuses.write();
                if let Some(entry) = ch_map.get_mut(&channel) {
                    entry.shadow_source_label = resolved.source_label.clone();
                    entry.is_probing = false;
                    entry.probing_source_label.clear();
                }
            }
            let proxied = build_single_variant_swap_backup_master(
                &state.base_url,
                &resolved.best_variant,
                &channel,
                &resolved.candidate_key,
            );
            let ascii_source_hdr: String = resolved
                .source_label
                .replace('·', "-")
                .chars()
                .filter(|c| c.is_ascii() && !c.is_ascii_control())
                .collect();
            let ascii_key_hdr: String = resolved
                .candidate_key
                .chars()
                .filter(|c| c.is_ascii() && !c.is_ascii_control())
                .collect();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/vnd.apple.mpegurl; charset=utf-8")
                .header(header::CACHE_CONTROL, "no-store")
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, XTRA_APP_ORIGIN)
                .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS")
                .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "*")
                .header(
                    header::ACCESS_CONTROL_EXPOSE_HEADERS,
                    "X-Xtra-Swap-Idx, X-Xtra-Swap-Key, X-Xtra-Swap-Source",
                )
                .header("X-Xtra-Swap-Idx", "0")
                .header("X-Xtra-Swap-Key", ascii_key_hdr)
                .header("X-Xtra-Swap-Source", ascii_source_hdr)
                .body(Body::from(proxied))
                .unwrap_or_else(|_| cors_error(StatusCode::INTERNAL_SERVER_ERROR, "Body error".into()))
        }
        None => {
            xtra_core::diag::error(
                "SWAP",
                format!(
                    "[{channel}] Aucun flux de secours propre trouvé (failed={}, {}ms)",
                    failed_set.len(),
                    t0.elapsed().as_millis()
                ),
            );
            cors_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "No clean Swap backup stream available".into(),
            )
        }
    }
}

fn is_weaver_vod_master(text: &str) -> bool {
    text.contains("weaver_cluster") || text.contains("elastic-weaver")
}

async fn fetch_usher_vod_master_for(
    twitch: &TwitchClient,
    video_id: &str,
    platform: &str,
    include_account_token: bool,
    supported_codecs: &str,
) -> Result<(String, String), anyhow::Error> {
    let tok = twitch
        .fetch_video_playback_token_for_platform(video_id, platform, include_account_token)
        .await?;
    let url = TwitchClient::build_usher_vod_url_for_platform(
        video_id,
        &tok,
        supported_codecs,
        platform,
    )?;
    let resp = twitch.http().get(&url).send().await?;
    if resp.status().is_success() {
        Ok((url, resp.text().await?))
    } else {
        Err(anyhow!("Usher VOD returned HTTP {}", resp.status()))
    }
}

async fn handle_vod_master(
    State(state): State<ProxyState>,
    Path(raw_id): Path<String>,
    Query(query): Query<VodQuery>,
) -> Response {
    let video_id = raw_id.trim_end_matches(".m3u8").trim().to_string();
    let is_preview = query.preview.unwrap_or(0) != 0;
    let cfg = state.config.read().clone();
    let twitch = state.twitch.read().clone();

    if !is_preview {
        *state.vod_audio.write() = VodAudioState::default();
    }

    // 1. Try official Usher VOD master (web/site without X-Device-Id avoids elastic-weaver 30s manifests).
    // If Twitch still routes to `weaver_cluster` (e.g. logged-in US A/B bucket), automatically fall back to
    // `platform=android`, which returns full CloudFront VOD manifests (`cloudfront_vod`) with complete duration!
    let mut used_platform = "web";
    let official_attempt = match fetch_usher_vod_master_for(
        &twitch,
        &video_id,
        "web",
        cfg.player.include_token_for_streams,
        &cfg.player.supported_codecs,
    )
    .await
    {
        Ok((url, text)) if is_weaver_vod_master(&text) => {
            xtra_core::diag::warn(
                "VOD",
                format!(
                    "[vod:{video_id}] Manifeste elastic-weaver (30s) détecté sur web -> bascule android/cloudfront_vod"
                ),
            );
            match fetch_usher_vod_master_for(
                &twitch,
                &video_id,
                "android",
                cfg.player.include_token_for_streams,
                &cfg.player.supported_codecs,
            )
            .await
            {
                Ok((a_url, a_text)) if !is_weaver_vod_master(&a_text) => {
                    used_platform = "android";
                    Ok((a_url, a_text))
                }
                _ => {
                    match fetch_usher_vod_master_for(
                        &twitch,
                        &video_id,
                        "android",
                        false,
                        &cfg.player.supported_codecs,
                    )
                    .await
                    {
                        Ok((a_url, a_text)) if !is_weaver_vod_master(&a_text) => {
                            used_platform = "android/anon";
                            Ok((a_url, a_text))
                        }
                        _ => Ok((url, text)),
                    }
                }
            }
        }
        other => other,
    };

    let (master_url, raw_master) = match official_attempt {
        Ok(pair) => {
            let cluster = if is_weaver_vod_master(&pair.1) {
                "weaver"
            } else {
                "cloudfront_vod"
            };
            xtra_core::diag::info(
                "VOD",
                format!("[vod:{video_id}] Usher VOD master OK ({used_platform} · {cluster})"),
            );
            pair
        }
        Err(e) if cfg.player.sub_only_vod_bypass => {
            xtra_core::diag::warn(
                "VOD",
                format!("[vod:{video_id}] Usher restreint ({e}) -> bypass CloudFront Sub-Only"),
            );
            tracing::info!("VOD {video_id} restricted ({e}), activating Sub-Only VOD CloudFront bypass");
            let resolved_seek = match query.seek.clone().filter(|s| !s.is_empty()) {
                Some(s) => Some(s),
                None => twitch.fetch_video_seek_preview(&video_id).await.ok().flatten(),
            };
            match build_sub_only_vod_master(&twitch, resolved_seek.as_deref()).await {
                Ok(pair) => {
                    xtra_core::diag::info("VOD", format!("[vod:{video_id}] Bypass CloudFront OK"));
                    pair
                }
                Err(be) => {
                    xtra_core::diag::error("VOD", format!("[vod:{video_id}] Bypass CloudFront échec: {be}"));
                    return cors_error(StatusCode::FORBIDDEN, format!("Sub-only bypass failed: {be}"));
                }
            }
        }
        Err(e) => {
            xtra_core::diag::error("VOD", format!("[vod:{video_id}] Erreur master: {e}"));
            return cors_error(StatusCode::BAD_GATEWAY, format!("VOD error: {e}"));
        }
    };

    let is_audio_only = query.audio_only.unwrap_or(0) != 0;
    let (filtered, variants) = if is_audio_only {
        extract_audio_only_master(&master_url, &raw_master)
            .unwrap_or_else(|| filter_master_portrait_and_variants(&master_url, &raw_master))
    } else {
        filter_master_portrait_and_variants(&master_url, &raw_master)
    };
    let channel_key = if is_preview {
        format!("vodprev_{video_id}")
    } else {
        format!("vod_{video_id}")
    };
    let rewritten = rewrite_master_to_proxy(
        &state,
        &channel_key,
        &master_url,
        &filtered,
        &variants,
        true,
        false,
        false,
        is_preview,
    );
    m3u8_response(rewritten)
}

async fn handle_recovered_vod_master(
    State(state): State<ProxyState>,
    Path(raw_key): Path<String>,
    Query(query): Query<VodQuery>,
) -> Response {
    let key = raw_key.trim_end_matches(".m3u8").trim().to_string();
    let is_preview = query.preview.unwrap_or(0) != 0;
    let entry = { state.recovered_vods.read().get(&key).cloned() };
    let Some((master_url, raw_master)) = entry else {
        return cors_error(StatusCode::NOT_FOUND, "Recovered VOD session expired".into());
    };
    if !is_preview {
        *state.vod_audio.write() = VodAudioState::default();
    }
    let is_audio_only = query.audio_only.unwrap_or(0) != 0;
    let (filtered, variants) = if is_audio_only {
        extract_audio_only_master(&master_url, &raw_master)
            .unwrap_or_else(|| filter_master_portrait_and_variants(&master_url, &raw_master))
    } else {
        filter_master_portrait_and_variants(&master_url, &raw_master)
    };
    let rewritten = rewrite_master_to_proxy(
        &state,
        &format!("rvod_{key}"),
        &master_url,
        &filtered,
        &variants,
        true,
        false,
        false,
        is_preview,
    );
    m3u8_response(rewritten)
}

async fn handle_variant_playlist(
    State(state): State<ProxyState>,
    Path(raw_token): Path<String>,
) -> Response {
    let token = raw_token.trim_end_matches(".m3u8");
    let mapping = match state.variants.read().get(token).cloned() {
        Some(m) => {
            m.last_used_ms.store(now_unix_ms(), Ordering::Relaxed);
            m
        }
        None => return cors_error(StatusCode::NOT_FOUND, "Unknown variant token".into()),
    };

    let cfg = state.config.read().clone();
    let twitch = state.twitch.read().clone();

    let resp = match twitch.stream_http().get(&mapping.upstream_url).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            xtra_core::diag::error(
                "NET",
                format!(
                    "[{}] Variant {} HTTP {}",
                    mapping.channel,
                    mapping.quality_label,
                    r.status()
                ),
            );
            return cors_error(StatusCode::BAD_GATEWAY, format!("Upstream HTTP {}", r.status()));
        }
        Err(e) => {
            xtra_core::diag::error(
                "NET",
                format!("[{}] Variant {} erreur réseau: {e}", mapping.channel, mapping.quality_label),
            );
            return cors_error(StatusCode::BAD_GATEWAY, format!("Upstream error: {e}"));
        }
    };

    let resp_date_header = resp
        .headers()
        .get(header::DATE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let raw_text = match resp.text().await {
        Ok(t) => t,
        Err(e) => return (StatusCode::BAD_GATEWAY, format!("Read error: {e}")).into_response(),
    };

    // Case A: VOD, Live DVR rewind, or Adblock (VOD) live archive
    if mapping.is_vod {
        // Exact XtraPlus TvExperimentalAdblock rule:
        // - Adblock (VOD) live playback (`is_live_vod`): STRIP `#EXT-X-PLAYLIST-TYPE` & `#EXT-X-START` so hls.js starts at live edge (-32s)!
        // - User DVR rewind / VOD replay (`!is_live_vod && !sliding_window`): KEEP `#EXT-X-PLAYLIST-TYPE:EVENT` for [0..duration] seeking!
        let keep_event_for_dvr = !mapping.is_live_vod && !mapping.sliding_window;
        let mut processed =
            absolutize_media_playlist(&mapping.upstream_url, &raw_text, keep_event_for_dvr);
        if mapping.sliding_window {
            processed = m3u8::apply_sliding_window(&processed, 18);
        } else if mapping.is_live_vod {
            // Keep a generous 30-minute DVR window (180 x 10s segments) on Adblock (VOD) so 30h+ marathon
            // streams never parse 11,000+ segments on every refresh while keeping full 30-min live rewind!
            processed = m3u8::apply_sliding_window(&processed, 180);
        }
        if !mapping.is_preview {
            if cfg.player.dmca_vod_audio_recovery {
                let session = {
                    let mut map = state.dmca_sessions.write();
                    if map.len() > 24 && !map.contains_key(&mapping.channel) {
                        map.retain(|k, _| k == &mapping.channel);
                    }
                    map.entry(mapping.channel.clone())
                        .or_insert_with(|| Arc::new(VodAudioSession::new()))
                        .clone()
                };
                let (rewritten, audio_state) = dmca::process_vod_playlist(
                    &session,
                    twitch.http(),
                    &mapping.upstream_url,
                    &processed,
                )
                .await;
                *state.vod_audio.write() = audio_state;
                processed = rewritten;
            } else {
                // Recovery disabled: rewrite raw CloudFront `-unmuted.` to `-muted.` and scan markers locally
                // (0 network calls, 0ms) so unlisted/recovered VODs never hit HTTP 403 on DMCA intros.
                let (rewritten, audio_state) = dmca::normalize_unmuted_and_scan_muted(&processed);
                *state.vod_audio.write() = audio_state;
                processed = rewritten;
            }
        } else {
            // Previews: normalize any raw `-unmuted.` to `-muted.` locally (0 network calls) so hover previews never 403.
            let (rewritten, _) = dmca::normalize_unmuted_and_scan_muted(&processed);
            processed = rewritten;
        }
        // Route CloudFront VOD/DVR segments through local streaming CORS proxy so WebView2 hls.js never gets CORS-blocked!
        processed = rewrite_segments_to_cors_proxy(&state.base_url, &processed);
        return m3u8_response(processed);
    }

    // Case B: Live Media Playlist
    record_twitch_server_time_from_playlist(&raw_text);
    if let Some(ref date_hdr) = resp_date_header {
        record_twitch_http_date_fallback(&mapping.upstream_url, date_hdr);
    }
    let shadow_arc = {
        let mut map = state.shadows.write();
        map.entry(mapping.channel.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(ChannelShadowState::new(&mapping.channel))))
            .clone()
    };

    // Unified Swap observer (Swap+ retired in 1.4.22): preserves native 1440p/4K HEVC/AV1
    // and minimal latency on `#mainVideo`, signaling `#backupVideo` whenever ads appear!
    let low_latency = cfg.player.low_latency_mode;
    let output = {
        let mut shadow = shadow_arc.lock().await;
        shadow.process_swap_observer(
            &mapping.upstream_url,
            &raw_text,
            &mapping.quality_label,
            low_latency,
        )
    };

    // Publish real-time Adblock status & exact countdown telemetry to UI HUD
    {
        let shadow = shadow_arc.lock().await;
        let mut st = state.status.write();
        st.active = cfg.adblock_mode != AdblockMode::Off || cfg.proxies.net_proxy_enabled;
        st.engine_name = state
            .active_channel_engine
            .read()
            .get(&mapping.channel)
            .cloned()
            .unwrap_or_else(|| "Swap".to_string());
        st.in_ad_break = shadow.in_ad_break;
        st.swap_needs_backup = shadow.swap_needs_backup;
        st.live_vod_active = false;
        st.session_ads_blocked = shadow.ads_blocked_count;
        st.current_ad_index = shadow.current_ad_index;
        st.total_ads_in_break = shadow.total_ads_in_break;
        st.ad_remaining_secs = shadow.ad_remaining_secs;
        st.ad_total_secs = shadow.ad_total_secs;
        st.ad_progress_pct = shadow.ad_progress_pct;
        st.ad_start_wall_ms = shadow.ad_start_wall_ms;
        st.ad_end_wall_ms = shadow.ad_end_wall_ms;
        st.ad_roll_type = shadow.ad_roll_type.clone();
        st.prefetch_segments = shadow.prefetch_segments;
        let (clk_ok, clk_off) = current_twitch_clock_offset();
        st.twitch_clock_calibrated = clk_ok;
        st.twitch_clock_offset_ms = clk_off;
        if !shadow.in_ad_break {
            st.shadow_source_label.clear();
            st.is_probing = false;
            st.probing_source_label.clear();
        }
        st.current_quality = if shadow.in_ad_break && !shadow.shadow_quality_label.is_empty() {
            shadow.shadow_quality_label.clone()
        } else {
            mapping.quality_label.clone()
        };
        let snapshot = st.clone();
        drop(st);
        state
            .channel_statuses
            .write()
            .insert(mapping.channel.clone(), snapshot);
    }

    m3u8_response(output)
}

/// `(calibrated, has_precise_server_time, offset_ms)` — exact port of XtraPlus Android `TwitchClock.kt`.
static TWITCH_CLOCK_OFFSET: once_cell::sync::Lazy<parking_lot::Mutex<(bool, bool, i64)>> =
    once_cell::sync::Lazy::new(|| parking_lot::Mutex::new((false, false, 0)));

fn record_twitch_clock_sample(server_ms: i64, precise: bool) {
    if server_ms < 1_700_000_000_000 {
        return;
    }
    let local_ms = chrono::Utc::now().timestamp_millis();
    let sample_offset = server_ms - local_ms;
    let mut guard = TWITCH_CLOCK_OFFSET.lock();
    if !guard.0 || (precise && !guard.1) {
        guard.0 = true;
        guard.1 = precise;
        guard.2 = sample_offset;
        return;
    }
    if !precise && guard.1 {
        return;
    }
    let delta = sample_offset - guard.2;
    if delta.abs() > 5_000 {
        guard.2 = sample_offset;
    } else {
        let weight = if precise { 0.30 } else { 0.15 };
        guard.2 += ((delta as f64) * weight).round() as i64;
    }
    if precise {
        guard.1 = true;
    }
}

/// Exact port of XtraPlus Android `TwitchClock.onTwitchInfoLine`: smooths `server_ms - local_utc_ms`
/// with 0.30 EMA (snapping immediately on jumps > 5s) from `#EXT-X-TWITCH-INFO:SERVER-TIME`.
fn record_twitch_server_time_from_playlist(text: &str) {
    let Some(server_ms) = m3u8::parse_twitch_server_time_ms(text) else {
        return;
    };
    record_twitch_clock_sample(server_ms, true);
}

/// Exact port of XtraPlus Android `TwitchClock.onHttpResponse`: RFC-1123 HTTP `Date` header fallback
/// (+500ms interval centering) on trusted Twitch/CDN hosts when `#EXT-X-TWITCH-INFO` hasn't been seen.
fn record_twitch_http_date_fallback(url: &str, date_header: &str) {
    if TWITCH_CLOCK_OFFSET.lock().1 {
        return;
    }
    let trusted = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .map(|h| {
            h == "twitch.tv"
                || h.ends_with(".twitch.tv")
                || h.ends_with(".ttvnw.net")
                || h.ends_with(".jtvnw.net")
                || h.ends_with(".cloudfront.net")
        })
        .unwrap_or(false);
    if !trusted {
        return;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(date_header.trim()) {
        record_twitch_clock_sample(dt.timestamp_millis() + 500, false);
    }
}

fn current_twitch_clock_offset() -> (bool, i64) {
    let g = *TWITCH_CLOCK_OFFSET.lock();
    (g.0, g.2)
}

type TokenCacheKey = (String, String, String, bool, bool);
static PLAYBACK_TOKEN_CACHE: once_cell::sync::Lazy<
    parking_lot::Mutex<HashMap<TokenCacheKey, (xtra_twitch::PlaybackToken, std::time::Instant)>>,
> = once_cell::sync::Lazy::new(|| parking_lot::Mutex::new(HashMap::new()));

async fn fetch_usher_master(
    twitch: &TwitchClient,
    channel: &str,
    platform: &str,
    player_type: &str,
    use_android: bool,
    include_token: bool,
    supported_codecs: &str,
    fast_bread: bool,
) -> Result<(String, String)> {
    let key: TokenCacheKey = (
        channel.to_lowercase(),
        platform.to_string(),
        player_type.to_string(),
        use_android,
        include_token,
    );
    let cached_tok = {
        let mut cache = PLAYBACK_TOKEN_CACHE.lock();
        if let Some((tok, ts)) = cache.get(&key) {
            if ts.elapsed() < Duration::from_secs(20) {
                Some(tok.clone())
            } else {
                cache.remove(&key);
                None
            }
        } else {
            None
        }
    };

    let (tok, was_cached) = if let Some(t) = cached_tok {
        (t, true)
    } else {
        let fresh = twitch
            .fetch_stream_playback_token(channel, platform, player_type, use_android, include_token)
            .await?;
        let mut cache = PLAYBACK_TOKEN_CACHE.lock();
        if cache.len() > 64 {
            cache.retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(20));
        }
        cache.insert(key.clone(), (fresh.clone(), std::time::Instant::now()));
        (fresh, false)
    };

    // Exact Android `ExoPlayerService.kt:6588-6593` parity:
    // When primary `playerType=embed` returns a token containing `"forbidden":true`,
    // fail immediately before calling Usher so `handle_live_master` falls back cleanly to `web/site`!
    if player_type == "embed" && tok.value.contains("\"forbidden\":true") {
        if was_cached {
            PLAYBACK_TOKEN_CACHE.lock().remove(&key);
        }
        return Err(anyhow!("Primary playerType=embed returned forbidden token"));
    }

    let url = TwitchClient::build_usher_live_url_with_latency(
        channel,
        &tok,
        supported_codecs,
        platform,
        fast_bread,
    )?;
    let resp = twitch.stream_http().get(&url).send().await?;
    if resp.status().is_success() {
        return Ok((url, resp.text().await?));
    }

    // If a cached token was rejected (403/404), evict and retry once with a fresh GQL token!
    if was_cached {
        PLAYBACK_TOKEN_CACHE.lock().remove(&key);
        let fresh = twitch
            .fetch_stream_playback_token(channel, platform, player_type, use_android, include_token)
            .await?;
        PLAYBACK_TOKEN_CACHE
            .lock()
            .insert(key, (fresh.clone(), std::time::Instant::now()));
        let retry_url = TwitchClient::build_usher_live_url_with_latency(
            channel,
            &fresh,
            supported_codecs,
            platform,
            fast_bread,
        )?;
        let retry_resp = twitch.stream_http().get(&retry_url).send().await?;
        if retry_resp.status().is_success() {
            return Ok((retry_url, retry_resp.text().await?));
        }
        return Err(anyhow!("Usher live HTTP {}", retry_resp.status()));
    }

    Err(anyhow!("Usher live HTTP {}", resp.status()))
}

/// Builds a crisp single-variant master playlist pointing at `chosen` via `/hls/live-raw`
/// so hover previews start immediately at the exact chosen resolution (480p or 360p) without ever dropping to 160p.
fn build_single_variant_preview_master(
    base_url: &str,
    master_url: &str,
    filtered_master: &str,
    chosen: &MasterVariant,
) -> String {
    let enc: String = url::form_urlencoded::byte_serialize(chosen.url.as_bytes()).collect();
    let raw_url = format!("{base_url}/hls/live-raw?u={enc}");
    let lines: Vec<&str> = filtered_master.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.starts_with("#EXT-X-STREAM-INF:") {
            if let Some(&u_line) = lines.get(i + 1) {
                let abs = resolve_url(master_url, u_line.trim());
                if abs == chosen.url {
                    return format!("#EXTM3U\n#EXT-X-VERSION:3\n{}\n{}\n", trimmed, raw_url);
                }
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    let bw = chosen.bandwidth.max(800_000);
    let w = if chosen.width > 0 { chosen.width } else { (chosen.height * 16) / 9 };
    let h = chosen.height.max(360);
    format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH={bw},RESOLUTION={w}x{h}\n{raw_url}\n"
    )
}

/// Reconstructs a multi-quality CloudFront master playlist directly from Twitch's storyboard/preview URL
/// (used for both Sub-Only VOD Bypass and Adblock VOD / Live DVR).
pub async fn build_sub_only_vod_master(
    twitch: &TwitchClient,
    seek_preview_url: Option<&str>,
) -> Result<(String, String)> {
    let sp = seek_preview_url.ok_or_else(|| anyhow!("Missing seekPreviewsURL for CloudFront bypass"))?;
    let parsed = Url::parse(sp)?;
    let host = parsed.host_str().ok_or_else(|| anyhow!("Invalid preview host"))?;
    let path = parsed.path().trim_start_matches('/');
    let vod_special_id = path
        .split('/')
        .next()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("Missing VOD special ID in preview URL"))?;
    let base_dir = format!("https://{host}/{vod_special_id}");

    let candidates = [
        ("chunked", "Source", 8_500_000, Some("1920x1080"), Some("60.000")),
        ("1440p60", "1440p60", 8_200_000, Some("2560x1440"), Some("60.000")),
        ("1080p60", "1080p60", 6_200_000, Some("1920x1080"), Some("60.000")),
        ("720p60", "720p60", 3_400_000, Some("1280x720"), Some("60.000")),
        ("480p30", "480p30", 1_420_000, Some("852x480"), Some("30.000")),
        ("360p30", "360p30", 630_000, Some("640x360"), Some("30.000")),
        ("audio_only", "Audio Only", 160_000, None, None),
    ];

    // Probe candidate qualities in parallel (fast HEAD checks)
    let mut futs = Vec::new();
    for (folder, name, bw, res, fps) in candidates {
        let client = twitch.http().clone();
        let url = format!("{base_dir}/{folder}/index-dvr.m3u8");
        futs.push(async move {
            let ok = client
                .get(&url)
                .header("Range", "bytes=0-256")
                .timeout(std::time::Duration::from_secs(3))
                .send()
                .await
                .map(|r| r.status().is_success() || r.status() == StatusCode::PARTIAL_CONTENT)
                .unwrap_or(false);
            if ok {
                Some((folder, name, bw, res, fps, url))
            } else {
                None
            }
        });
    }

    let results = futures_util::future::join_all(futs).await;
    let found: Vec<_> = results.into_iter().flatten().collect();
    if found.is_empty() {
        return Err(anyhow!("No CloudFront VOD variants reachable at {base_dir}"));
    }

    let mut m3u8 = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
    for (folder, name, bw, res, fps, url) in found {
        if let (Some(r), Some(f)) = (res, fps) {
            m3u8.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={bw},RESOLUTION={r},FRAME-RATE={f},VIDEO=\"{folder}\",NAME=\"{name}\"\n{url}\n"
            ));
        } else {
            m3u8.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={bw},VIDEO=\"{folder}\",NAME=\"{name}\"\n{url}\n"
            ));
        }
    }

    Ok((format!("{base_dir}/master.m3u8"), m3u8))
}

/// Exact Android ExoPlayerService.kt:3300-3314 parity:
/// Emits a single-variant master playlist pointing ONLY to the verified highest-resolution backup variant
/// via `/hls/live-raw?backup=1&ch=...&idx=...`, guaranteeing hls.js starts straight at that exact quality
/// (e.g. 360p30 on autoplay, 1080p60 on embed) and never opens an unverified 160p track.
fn build_single_variant_swap_backup_master(
    base_url: &str,
    chosen: &MasterVariant,
    channel: &str,
    candidate_key: &str,
) -> String {
    let enc: String = url::form_urlencoded::byte_serialize(chosen.url.as_bytes()).collect();
    let ch_enc: String = url::form_urlencoded::byte_serialize(channel.as_bytes()).collect();
    let key_enc: String = url::form_urlencoded::byte_serialize(candidate_key.as_bytes()).collect();
    let raw_url = format!("{base_url}/hls/live-raw?u={enc}&backup=1&ch={ch_enc}&key={key_enc}");
    let bw = chosen.bandwidth.max(800_000);
    let h = chosen.height.max(360);
    let w = if chosen.width > 0 { chosen.width } else { (h * 16) / 9 };
    let mut inf = format!("#EXT-X-STREAM-INF:BANDWIDTH={bw},RESOLUTION={w}x{h}");
    if chosen.frame_rate.is_finite() && chosen.frame_rate > 0.5 {
        inf.push_str(&format!(",FRAME-RATE={:.3}", chosen.frame_rate));
    }
    if !chosen.codecs.is_empty() {
        inf.push_str(&format!(",CODECS=\"{}\"", chosen.codecs));
    }
    format!("#EXTM3U\n#EXT-X-VERSION:3\n{inf}\n{raw_url}\n")
}

fn rewrite_master_to_live_raw(
    base_url: &str,
    master_url: &str,
    master_text: &str,
    low_latency: bool,
) -> String {
    let mut out = String::with_capacity(master_text.len() + 512);
    let ll_suffix = if low_latency { "&ll=1" } else { "" };
    for line in master_text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let abs = resolve_url(master_url, trimmed);
            let enc: String = url::form_urlencoded::byte_serialize(abs.as_bytes()).collect();
            out.push_str(&format!("{base_url}/hls/live-raw?u={enc}{ll_suffix}"));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

async fn handle_live_raw_playlist(
    State(state): State<ProxyState>,
    Query(q): Query<RawUrlQuery>,
) -> Response {
    let allowed = {
        let cfg = state.config.read();
        is_allowed_hls_upstream_url(&q.u, &cfg)
    };
    if !allowed {
        return cors_error(StatusCode::FORBIDDEN, "Blocked upstream playlist host".into());
    }
    let twitch = state.twitch.read().clone();
    let resp = match twitch.stream_http().get(&q.u).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            xtra_core::diag::error("NET", format!("/hls/live-raw HTTP {}", r.status()));
            return cors_error(StatusCode::BAD_GATEWAY, format!("Live raw HTTP {}", r.status()));
        }
        Err(e) => {
            xtra_core::diag::error("NET", format!("/hls/live-raw erreur: {e}"));
            return cors_error(StatusCode::BAD_GATEWAY, format!("Live raw err: {e}"));
        }
    };
    let resp_date_header = resp
        .headers()
        .get(header::DATE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let text = match resp.text().await {
        Ok(t) => t,
        Err(e) => return cors_error(StatusCode::BAD_GATEWAY, format!("Read err: {e}")),
    };
    // Keep segments pointing directly at `video-edge-*.hls.ttvnw.net` (zero segment proxying!),
    // only absolutize relative URLs & `#EXT-X-MAP` URIs so hls.js loads cleanly with CORS!
    let mut out = String::with_capacity(text.len() + 256);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#EXT-X-MAP:") {
            out.push_str(&m3u8::absolutize_uri_attribute(&q.u, trimmed));
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            out.push_str(&resolve_url(&q.u, trimmed));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    // Continuous Classic Swap backup ad surveillance (exact XtraPlus ExoPlayerService.kt:3101 parity!):
    // If an ad reaches the live edge of the active backup stream, return HTTP 410 so frontend
    // immediately advances to the next candidate (`nextVideoSwap`) instead of displaying ads!
    if q.backup.unwrap_or(0) != 0 {
        let cleaned = m3u8::disable_delta_skipping(&out);
        if m3u8::classic_swap_playlist_has_ad(&q.u, &cleaned, false) {
            let ch = q.ch.as_deref().unwrap_or("?").to_ascii_lowercase();
            let idx = q.idx.unwrap_or(0);
            let mut failed_key = q.key.clone().unwrap_or_default();
            let shadow_arc_opt = { state.shadows.read().get(&ch).cloned() };
            if let Some(shadow_arc) = shadow_arc_opt {
                let mut st = shadow_arc.lock().await;
                if failed_key.is_empty() {
                    if let Some(ref ak) = st.active_backup_candidate_key {
                        failed_key = ak.clone();
                    }
                }
                if !failed_key.is_empty() {
                    st.failed_candidates_this_break.insert(failed_key.clone());
                }
            }
            xtra_core::diag::warn(
                "SWAP",
                format!("[{ch}] Pub détectée en cours de lecture sur backup (key={failed_key}) -> candidat suivant (HTTP 410)"),
            );
            let ascii_key: String = failed_key
                .chars()
                .filter(|c| c.is_ascii() && !c.is_ascii_control())
                .collect();
            return Response::builder()
                .status(StatusCode::GONE)
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, XTRA_APP_ORIGIN)
                .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, "X-Xtra-Swap-Idx, X-Xtra-Swap-Key")
                .header("X-Xtra-Swap-Idx", idx.to_string())
                .header("X-Xtra-Swap-Key", ascii_key)
                .body(Body::from("Ad detected on Swap backup"))
                .unwrap_or_else(|_| cors_error(StatusCode::GONE, "Ad detected on Swap backup".into()));
        }
        return m3u8_response(cleaned);
    }

    if q.ll.unwrap_or(0) != 0 {
        record_twitch_server_time_from_playlist(&out);
        if let Some(ref date_hdr) = resp_date_header {
            record_twitch_http_date_fallback(&q.u, date_hdr);
        }
        let parsed = m3u8::parse_media_playlist(&q.u, &out);
        let cleaned = m3u8::disable_delta_skipping(&out);
        let (promoted, count) = m3u8::promote_clean_twitch_prefetches(&q.u, &cleaned, &parsed);
        let stabilized = m3u8::stabilize_media_sequence_urls(&q.u, &promoted);
        let (clk_ok, clk_off) = current_twitch_clock_offset();
        {
            let mut st = state.status.write();
            st.prefetch_segments = count.min(u8::MAX as usize) as u8;
            st.twitch_clock_calibrated = clk_ok;
            st.twitch_clock_offset_ms = clk_off;
        }
        return m3u8_response(stabilized);
    }
    m3u8_response(out)
}

fn rewrite_master_to_proxy(
    state: &ProxyState,
    channel: &str,
    master_url: &str,
    master_text: &str,
    variants: &[m3u8::MasterVariant],
    is_vod: bool,
    is_live_vod: bool,
    sliding_window: bool,
    is_preview: bool,
) -> String {
    let mut out = String::with_capacity(master_text.len() + 512);
    let mut map = state.variants.write();
    let now_ms = now_unix_ms();
    if map.len() > 256 {
        // Evict ONLY stale entries (>10 min unused) — NEVER clear active streams or Multi-Stream tiles!
        let cutoff = now_ms.saturating_sub(10 * 60 * 1000);
        map.retain(|_, v| {
            v.channel == channel || v.last_used_ms.load(Ordering::Relaxed) >= cutoff
        });
        if map.len() > 512 {
            let mut entries: Vec<(String, u64)> = map
                .iter()
                .filter(|(_, v)| v.channel != channel)
                .map(|(k, v)| (k.clone(), v.last_used_ms.load(Ordering::Relaxed)))
                .collect();
            entries.sort_by_key(|(_, ts)| *ts);
            let remove_n = entries.len() / 2;
            for (k, _) in entries.into_iter().take(remove_n) {
                map.remove(&k);
            }
        }
    }

    let mut variant_idx = 0usize;
    for line in master_text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let abs = resolve_url(master_url, trimmed);
            let meta = variants.get(variant_idx).cloned();
            let label = meta
                .as_ref()
                .map(|v| v.label())
                .unwrap_or_else(|| "Source".to_string());
            variant_idx += 1;

            let token = format!("v_{}_{}", channel, variant_idx);
            map.insert(
                token.clone(),
                VariantMapping {
                    channel: channel.to_string(),
                    upstream_url: abs,
                    is_vod,
                    is_live_vod,
                    sliding_window,
                    is_preview,
                    quality_label: label,
                    variant_meta: meta,
                    last_used_ms: Arc::new(AtomicU64::new(now_ms)),
                },
            );
            out.push_str(&format!("{}/variant/{token}.m3u8", state.base_url));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn absolutize_media_playlist(base_url: &str, text: &str, keep_event_for_dvr: bool) -> String {
    let is_live_vod = !text.contains("#EXT-X-ENDLIST");
    let has_playlist_type = text.contains("#EXT-X-PLAYLIST-TYPE:");
    let mut injected_event = false;
    let mut out = String::with_capacity(text.len() + 512);
    for line in text.lines() {
        let trimmed = line.trim();
        // When sliding_window (Multi-Stream/PiP) is on, strip EVENT/START so player starts at live edge;
        // For full DVR rewind, KEEP (or inject) `#EXT-X-PLAYLIST-TYPE:EVENT` so hls.js seeks smoothly from 0..duration!
        if !keep_event_for_dvr
            && is_live_vod
            && (trimmed.starts_with("#EXT-X-PLAYLIST-TYPE:EVENT")
                || trimmed.starts_with("#EXT-X-START:"))
        {
            continue;
        }
        if keep_event_for_dvr && trimmed.starts_with("#EXT-X-START:") {
            continue;
        }
        if trimmed.starts_with("#EXT-X-MAP:") {
            out.push_str(&m3u8::absolutize_uri_attribute(base_url, trimmed));
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            out.push_str(&resolve_url(base_url, trimmed));
        } else {
            out.push_str(line);
        }
        out.push('\n');
        if keep_event_for_dvr && is_live_vod && !has_playlist_type && !injected_event && trimmed == "#EXTM3U" {
            out.push_str("#EXT-X-PLAYLIST-TYPE:EVENT\n");
            injected_event = true;
        }
    }
    out
}

async fn handle_raw_playlist(
    State(state): State<ProxyState>,
    Query(q): Query<RawUrlQuery>,
) -> Response {
    let allowed = {
        let cfg = state.config.read();
        is_allowed_hls_upstream_url(&q.u, &cfg)
    };
    if !allowed {
        return cors_error(StatusCode::FORBIDDEN, "Blocked upstream playlist host".into());
    }
    let twitch = state.twitch.read().clone();
    let resp = match twitch.http().get(&q.u).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => return cors_error(StatusCode::BAD_GATEWAY, format!("Playlist HTTP {}", r.status())),
        Err(e) => return cors_error(StatusCode::BAD_GATEWAY, format!("Playlist err: {e}")),
    };
    let text = match resp.text().await {
        Ok(t) => t,
        Err(e) => return cors_error(StatusCode::BAD_GATEWAY, format!("Read err: {e}")),
    };
    let abs = absolutize_media_playlist(&q.u, &text, true);
    let (normalized, _) = dmca::normalize_unmuted_and_scan_muted(&abs);
    let proxied = rewrite_segments_to_cors_proxy(&state.base_url, &normalized);
    m3u8_response(proxied)
}

async fn handle_segment_proxy(
    State(state): State<ProxyState>,
    Query(q): Query<RawUrlQuery>,
) -> Response {
    let allowed = {
        let cfg = state.config.read();
        is_allowed_hls_upstream_url(&q.u, &cfg)
    };
    if !allowed {
        return cors_error(StatusCode::FORBIDDEN, "Blocked upstream segment host".into());
    }
    let twitch = state.twitch.read().clone();
    let resp = match twitch.http().get(&q.u).send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) if matches!(r.status(), StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) => {
            if let Some(muted_url) = dmca::unmuted_to_muted_url(&q.u) {
                match twitch.http().get(&muted_url).send().await {
                    Ok(r2) if r2.status().is_success() => r2,
                    Ok(r2) => return cors_error(r2.status(), format!("Segment HTTP {}", r2.status())),
                    Err(e) => return cors_error(StatusCode::BAD_GATEWAY, format!("Segment err: {e}")),
                }
            } else {
                return cors_error(r.status(), format!("Segment HTTP {}", r.status()));
            }
        }
        Ok(r) => return cors_error(r.status(), format!("Segment HTTP {}", r.status())),
        Err(e) => return cors_error(StatusCode::BAD_GATEWAY, format!("Segment err: {e}")),
    };
    let content_type = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("video/mp2t")
        .to_string();
    let body = Body::from_stream(resp.bytes_stream());
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, XTRA_APP_ORIGIN)
        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS")
        .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "*")
        .body(body)
        .unwrap_or_else(|_| cors_error(StatusCode::INTERNAL_SERVER_ERROR, "Body error".into()))
}

fn expand_hls_proxy_template(
    template: &str,
    channel: &str,
    supported_codecs: &str,
    low_latency: bool,
) -> String {
    // Exact XtraPlus ExoPlayerService.buildCustomProxyUrl() parity:
    // Luminous, Nadeko, and PerfProd expect `/live/$channel?allow_source=true&...` WITHOUT `.m3u8`!
    let mut s = template
        .trim()
        .replace("$channel", channel)
        .replace("{channel}", channel);
    if !s.starts_with("http://") && !s.starts_with("https://") {
        s = format!("https://{s}");
    }
    if let Ok(mut parsed) = url::Url::parse(&s) {
        let existing_keys: std::collections::HashSet<String> = parsed
            .query_pairs()
            .map(|(k, _)| k.to_string())
            .collect();
        {
            let mut qp = parsed.query_pairs_mut();
            if !existing_keys.contains("allow_source") {
                qp.append_pair("allow_source", "true");
            }
            if !existing_keys.contains("allow_audio_only") {
                qp.append_pair("allow_audio_only", "true");
            }
            if low_latency && !existing_keys.contains("fast_bread") {
                qp.append_pair("fast_bread", "true");
            }
            if !existing_keys.contains("include_unavailable") {
                qp.append_pair("include_unavailable", "true");
            }
            let codecs = supported_codecs.trim();
            if !codecs.is_empty() && !existing_keys.contains("supported_codecs") {
                qp.append_pair("supported_codecs", codecs);
            }
        }
        return parsed.to_string();
    }
    s
}

#[cfg(test)]
mod proxy_url_tests {
    use super::{build_single_variant_swap_backup_master, expand_hls_proxy_template, MasterVariant};

    #[test]
    fn expands_luminous_and_nadeko_without_m3u8_and_with_xtraplus_params() {
        let url = expand_hls_proxy_template(
            "eu.luminous.dev/live/$channel",
            "byilhann",
            "av1,h265,h264",
            true,
        );
        assert!(url.starts_with("https://eu.luminous.dev/live/byilhann?"));
        assert!(!url.contains(".m3u8"));
        assert!(url.contains("allow_source=true"));
        assert!(url.contains("allow_audio_only=true"));
        assert!(url.contains("fast_bread=true"));
        assert!(url.contains("include_unavailable=true"));
        assert!(url.contains("supported_codecs="));
    }

    #[test]
    fn single_variant_swap_backup_master_emits_only_verified_variant() {
        let chosen = MasterVariant {
            url: "https://video-weaver.cdg02.hls.ttvnw.net/v1/playlist/360p30.m3u8".into(),
            bandwidth: 810_000,
            width: 640,
            height: 360,
            frame_rate: 30.0,
            codecs: "avc1.4d401e,mp4a.40.2".into(),
        };
        let m3u8 = build_single_variant_swap_backup_master(
            "http://127.0.0.1:55994",
            &chosen,
            "kamet0",
            "android/autoplay:kd1unb4b3q4t58fwlpcbzcbnm76a8fp",
        );
        let stream_inf_count = m3u8
            .lines()
            .filter(|l| l.starts_with("#EXT-X-STREAM-INF:"))
            .count();
        assert_eq!(stream_inf_count, 1);
        assert!(m3u8.contains("RESOLUTION=640x360"));
        assert!(m3u8.contains("FRAME-RATE=30.000"));
        assert!(m3u8.contains("CODECS=\"avc1.4d401e,mp4a.40.2\""));
        assert!(m3u8.contains("http://127.0.0.1:55994/hls/live-raw?u="));
        assert!(m3u8.contains("&backup=1&ch=kamet0&key="));
        assert!(!m3u8.contains("160p"));
    }
}

fn rewrite_segments_to_cors_proxy(base_url: &str, text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 1024);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#EXT-X-MAP:") {
            if let Some(start) = trimmed.find("URI=\"") {
                let after = &trimmed[start + 5..];
                if let Some(end) = after.find('"') {
                    let orig = &after[..end];
                    if orig.starts_with("https://") {
                        let enc: String = url::form_urlencoded::byte_serialize(orig.as_bytes()).collect();
                        let rep = format!("{base_url}/hls/seg?u={enc}");
                        out.push_str(&trimmed[..start + 5]);
                        out.push_str(&rep);
                        out.push_str(&after[end..]);
                        out.push('\n');
                        continue;
                    }
                }
            }
            out.push_str(line);
        } else if trimmed.starts_with("https://") {
            let enc: String = url::form_urlencoded::byte_serialize(trimmed.as_bytes()).collect();
            out.push_str(&format!("{base_url}/hls/seg?u={enc}"));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn m3u8_response(body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/vnd.apple.mpegurl; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, XTRA_APP_ORIGIN),
            (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS"),
            (header::ACCESS_CONTROL_ALLOW_HEADERS, "*"),
        ],
        body,
    )
        .into_response()
}

fn cors_error(status: StatusCode, msg: String) -> Response {
    (
        status,
        [
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, XTRA_APP_ORIGIN),
            (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, OPTIONS"),
            (header::ACCESS_CONTROL_ALLOW_HEADERS, "*"),
        ],
        msg,
    )
        .into_response()
}

#[cfg(test)]
mod upstream_allowlist_tests {
    use super::is_allowed_hls_upstream_url;
    use xtra_core::{AppConfig, HlsProxyEntry};

    #[test]
    fn hls_upstream_allowlist_blocks_arbitrary_hosts_and_allows_twitch_and_custom_proxies() {
        let mut cfg = AppConfig::default();
        assert!(is_allowed_hls_upstream_url(
            "https://video-edge-c12345.cdg01.abs.hls.ttvnw.net/v1/playlist/abc.m3u8",
            &cfg
        ));
        assert!(is_allowed_hls_upstream_url(
            "https://d3stzm2eumvgb4.cloudfront.net/abc/chunked/index-dvr.m3u8",
            &cfg
        ));
        assert!(is_allowed_hls_upstream_url(
            "https://eu.luminous.dev/live/sample",
            &cfg
        ));
        assert!(!is_allowed_hls_upstream_url("https://127.0.0.1/secret", &cfg));
        assert!(!is_allowed_hls_upstream_url("https://169.254.169.254/latest/meta-data", &cfg));
        assert!(!is_allowed_hls_upstream_url("https://evil.example.com/foo.m3u8", &cfg));
        assert!(!is_allowed_hls_upstream_url("http://video-edge.hls.ttvnw.net/a.m3u8", &cfg));
        assert!(!is_allowed_hls_upstream_url("https://ttvnw.net@evil.com/a.m3u8", &cfg));
        assert!(!is_allowed_hls_upstream_url("https://notttvnw.net/a.m3u8", &cfg));
        assert!(!is_allowed_hls_upstream_url("https://eu.luminous.dev:8443/a.m3u8", &cfg));

        cfg.proxies.hls_proxies.push(HlsProxyEntry {
            id: "p1".into(),
            name: "My Proxy".into(),
            region: "EU".into(),
            url_template: "my-custom-relay.example.org/live/$channel".into(),
            enabled: true,
            builtin: false,
        });
        assert!(is_allowed_hls_upstream_url(
            "https://my-custom-relay.example.org/live/abc.m3u8",
            &cfg
        ));
        assert!(is_allowed_hls_upstream_url(
            "https://edge1.my-custom-relay.example.org/seg.ts",
            &cfg
        ));
    }
}
