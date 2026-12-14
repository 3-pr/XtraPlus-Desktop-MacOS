use parking_lot::RwLock;
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use xtra_core::VideoInfo;
use xtra_twitch::TwitchClient;

const VODVOD_API_BASE: &str = "https://api.vodvod.top/channels/@";
const MAX_RECOVER_RECENT_STREAMS: usize = 25;
const DEFAULT_RECOVER_MAX_OFFSET_SEC: i64 = 30;
const RECOVER_PROBE_CONCURRENCY: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveredStreamEntry {
    pub stream_id: String,
    pub start_time_iso: String,
    pub start_epoch_sec: i64,
    pub title: Option<String>,
    pub duration_seconds: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveredVodResult {
    pub entry: RecoveredStreamEntry,
    pub base_dir: String,
    pub master_url: String,
    pub quality_count: usize,
}

/// Exact XtraPlus `TvExperimentalAdblock.MIN_INITIAL_VOD_DURATION_MS`
const MIN_INITIAL_VOD_DURATION_MS: u64 = 12_000;

/// Exact 21 Twitch VOD CDN domains from XtraPlus `TwitchApiHelper.vodDomains` (probed reversed, CloudFront first).
const VOD_DOMAINS: &[&str] = &[
    "https://d1ndex63qxojbr.cloudfront.net",
    "https://d2vi6trrdongqn.cloudfront.net",
    "https://d3stzm2eumvgb4.cloudfront.net",
    "https://d3fi1amfgojobc.cloudfront.net",
    "https://d3aqoihi2n8ty8.cloudfront.net",
    "https://ddacn6pr5v0tl.cloudfront.net",
    "https://d1mhjrowxxagfy.cloudfront.net",
    "https://d1ymi26ma8va5x.cloudfront.net",
    "https://d2vjef5jvl6bfs.cloudfront.net",
    "https://d3vd9lfkzbru3h.cloudfront.net",
    "https://d1m7jfoe9zdc1j.cloudfront.net",
    "https://dgeft87wbj63p.cloudfront.net",
    "https://d3c27h4odz752x.cloudfront.net",
    "https://d2aba1wr3818hz.cloudfront.net",
    "https://d2nvs31859zcd8.cloudfront.net",
    "https://ds0h3roq6wcgc.cloudfront.net",
    "https://dqrpb9wgowsf5.cloudfront.net",
    "https://d2e2de1etea730.cloudfront.net",
    "https://vod-pop-secure.twitch.tv",
    "https://vod-metro.twitch.tv",
    "https://vod-secure.twitch.tv",
];

#[derive(Debug, Clone)]
pub struct TranscodeSpec {
    pub folder: &'static str,
    pub name: &'static str,
    pub bandwidth: u64,
    pub resolution: Option<&'static str>,
    pub frame_rate: Option<&'static str>,
}

const TRANSCODE_SPECS: &[TranscodeSpec] = &[
    TranscodeSpec { folder: "1440p60", name: "1440p60", bandwidth: 8_500_000, resolution: Some("2560x1440"), frame_rate: Some("60.000") },
    TranscodeSpec { folder: "1440p30", name: "1440p30", bandwidth: 6_500_000, resolution: Some("2560x1440"), frame_rate: Some("30.000") },
    TranscodeSpec { folder: "1080p60", name: "1080p60", bandwidth: 6_200_000, resolution: Some("1920x1080"), frame_rate: Some("60.000") },
    TranscodeSpec { folder: "1080p30", name: "1080p30", bandwidth: 4_500_000, resolution: Some("1920x1080"), frame_rate: Some("30.000") },
    TranscodeSpec { folder: "720p60", name: "720p60", bandwidth: 3_400_000, resolution: Some("1280x720"), frame_rate: Some("60.000") },
    TranscodeSpec { folder: "720p30", name: "720p30", bandwidth: 2_370_000, resolution: Some("1280x720"), frame_rate: Some("30.000") },
    TranscodeSpec { folder: "480p30", name: "480p30", bandwidth: 1_420_000, resolution: Some("852x480"), frame_rate: Some("30.000") },
    TranscodeSpec { folder: "360p30", name: "360p30", bandwidth: 630_000, resolution: Some("640x360"), frame_rate: Some("30.000") },
    TranscodeSpec { folder: "160p30", name: "160p30", bandwidth: 230_000, resolution: Some("284x160"), frame_rate: Some("30.000") },
    TranscodeSpec { folder: "audio_only", name: "Audio Only", bandwidth: 160_000, resolution: None, frame_rate: None },
];

#[derive(Debug, Clone)]
pub struct CachedLiveVod {
    pub base_dir: String,
    pub created_at_iso: String,
    pub variants: Vec<TranscodeSpec>,
}

pub type LiveVodCache = Arc<RwLock<HashMap<String, CachedLiveVod>>>;

pub struct ResolvedLiveVod {
    pub base_dir: String,
    pub base_url: String,
    pub master_m3u8: String,
    pub created_at_iso: String,
    pub vod_duration_ms: u64,
    pub lowest_preview_url: Option<String>,
}

/// Exact Rust port of XtraPlus Android `TvExperimentalAdblock.resolveLiveVod`:
/// Computes `SHA-1("{login}_{streamId}_{createdAtSecs + offset}")[..20]`, probes all 21 CloudFront/VOD domains
/// in parallel (`Range: bytes=0-2048`), discovers all transcode variants, and builds a multivariant master playlist.
pub async fn resolve_live_vod(
    twitch: &TwitchClient,
    channel_login: &str,
    cache: &LiveVodCache,
) -> Option<ResolvedLiveVod> {
    let login = channel_login.trim().to_lowercase();
    if login.is_empty() {
        return None;
    }

    let (stream_id, created_iso, created_secs) =
        twitch.fetch_live_stream_meta(&login).await.ok().flatten()?;
    let cache_key = format!("{login}_{stream_id}");

    // Fast path: reuse cached CDN base_dir & variants if still live
    let cached_opt = cache.read().get(&cache_key).cloned();
    if let Some(cached) = cached_opt {
        let chunked_url = format!("{}/chunked/index-dvr.m3u8", cached.base_dir);
        if let Some(snippet) = fetch_playlist_if_valid(twitch.http(), &chunked_url).await {
            let duration_ms = parse_vod_duration_ms(&snippet);
            if duration_ms >= MIN_INITIAL_VOD_DURATION_MS {
                let master_m3u8 = build_master_m3u8(&cached.base_dir, &cached.variants);
                let lowest_preview_url = pick_lowest_preview_url(&cached.base_dir, &cached.variants);
                return Some(ResolvedLiveVod {
                    base_dir: cached.base_dir.clone(),
                    base_url: format!("{}/master.m3u8", cached.base_dir),
                    master_m3u8,
                    created_at_iso: cached.created_at_iso,
                    vod_duration_ms: duration_ms,
                    lowest_preview_url,
                });
            }
            return None;
        } else {
            cache.write().remove(&cache_key);
        }
    }

    // Probe primary offsets (0, -1) first, then wider clock-skew offsets (1, -2, 2)
    let found = match probe_domains_for_offsets(twitch.http(), &login, &stream_id, created_secs, &[0, -1]).await {
        Some(f) => Some(f),
        None => probe_domains_for_offsets(twitch.http(), &login, &stream_id, created_secs, &[1, -2, 2]).await,
    }?;

    let (base_dir, snippet) = found;
    let duration_ms = parse_vod_duration_ms(&snippet);
    if duration_ms < MIN_INITIAL_VOD_DURATION_MS {
        tracing::info!(
            "[{}] Adblock (VOD): live archive too young ({}ms < {}ms), falling back to Swap",
            login,
            duration_ms,
            MIN_INITIAL_VOD_DURATION_MS
        );
        return None;
    }

    let variants = probe_available_variants(twitch.http(), &base_dir).await;
    let lowest_preview_url = pick_lowest_preview_url(&base_dir, &variants);
    {
        let mut map = cache.write();
        if map.len() > 32 {
            map.clear();
        }
        map.insert(
            cache_key,
            CachedLiveVod {
                base_dir: base_dir.clone(),
                created_at_iso: created_iso.clone(),
                variants: variants.clone(),
            },
        );
    }

    tracing::info!(
        "[{}] Adblock (VOD): resolved {} ({} variants, {}s recorded)",
        login,
        base_dir,
        variants.len(),
        duration_ms / 1000
    );

    let master_m3u8 = build_master_m3u8(&base_dir, &variants);
    Some(ResolvedLiveVod {
        base_dir: base_dir.clone(),
        base_url: format!("{base_dir}/master.m3u8"),
        master_m3u8,
        created_at_iso: created_iso,
        vod_duration_ms: duration_ms,
        lowest_preview_url,
    })
}

fn pick_lowest_preview_url(base_dir: &str, variants: &[TranscodeSpec]) -> Option<String> {
    variants
        .iter()
        .rev()
        .find(|v| v.folder != "audio_only")
        .map(|v| format!("{base_dir}/{}/index-dvr.m3u8", v.folder))
}

async fn probe_domains_for_offsets(
    http: &reqwest::Client,
    login: &str,
    stream_id: &str,
    created_secs: i64,
    offsets: &[i64],
) -> Option<(String, String)> {
    let sem = Arc::new(Semaphore::new(12));
    let found_flag = Arc::new(AtomicBool::new(false));
    let result_slot: Arc<RwLock<Option<(String, String)>>> = Arc::new(RwLock::new(None));
    let mut handles = Vec::new();

    for &offset in offsets {
        if found_flag.load(Ordering::Acquire) {
            break;
        }
        let slug = format!("{login}_{stream_id}_{}", created_secs + offset);
        let hash20 = sha1_hex_20(slug.as_bytes());
        for &domain in VOD_DOMAINS {
            let base_dir = format!("{domain}/{hash20}_{slug}");
            let url = format!("{base_dir}/chunked/index-dvr.m3u8");
            let sem_c = sem.clone();
            let flag_c = found_flag.clone();
            let slot_c = result_slot.clone();
            let client = http.clone();
            handles.push(tokio::spawn(async move {
                let Ok(_permit) = sem_c.acquire().await else {
                    return;
                };
                if flag_c.load(Ordering::Acquire) {
                    return;
                }
                if let Some(body) = fetch_playlist_if_valid(&client, &url).await {
                    if !flag_c.swap(true, Ordering::AcqRel) {
                        *slot_c.write() = Some((base_dir, body));
                    }
                }
            }));
        }
    }

    for h in handles {
        let _ = h.await;
    }

    let out = result_slot.read().clone();
    out
}

async fn probe_available_variants(http: &reqwest::Client, base_dir: &str) -> Vec<TranscodeSpec> {
    let mut futs = Vec::with_capacity(TRANSCODE_SPECS.len());
    for spec in TRANSCODE_SPECS {
        let client = http.clone();
        let url = format!("{base_dir}/{}/index-dvr.m3u8", spec.folder);
        let spec_c = spec.clone();
        futs.push(async move {
            if fetch_playlist_if_valid(&client, &url).await.is_some() {
                Some(spec_c)
            } else {
                None
            }
        });
    }
    let available: Vec<TranscodeSpec> = futures_util::future::join_all(futs)
        .await
        .into_iter()
        .flatten()
        .collect();

    let has_1440 = available.iter().any(|v| v.folder.starts_with("1440p"));
    let has_1080 = available.iter().any(|v| v.folder.starts_with("1080p"));
    let source_res = if has_1440 {
        "3840x2160"
    } else if has_1080 {
        "2560x1440"
    } else {
        "1920x1080"
    };

    let mut out = Vec::with_capacity(available.len() + 1);
    out.push(TranscodeSpec {
        folder: "chunked",
        name: "Source",
        bandwidth: 9_500_000,
        resolution: Some(source_res),
        frame_rate: Some("60.000"),
    });
    out.extend(available);
    out
}

async fn fetch_playlist_if_valid(http: &reqwest::Client, url: &str) -> Option<String> {
    let resp = http
        .get(url)
        .header("Range", "bytes=0-2048")
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .ok()?;
    if resp.status() != StatusCode::OK && resp.status() != StatusCode::PARTIAL_CONTENT {
        return None;
    }
    let text = resp.text().await.ok()?;
    if text.trim_start().starts_with("#EXTM3U") {
        Some(text)
    } else {
        None
    }
}

fn parse_vod_duration_ms(playlist_text: &str) -> u64 {
    let mut total_tag_secs = 0.0f64;
    let mut extinf_secs = 0.0f64;
    for line in playlist_text.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("#EXT-X-TWITCH-TOTAL-SECS:") {
            if let Ok(v) = rest.trim().parse::<f64>() {
                if v > 0.0 {
                    total_tag_secs = v;
                }
            }
        } else if let Some(rest) = t.strip_prefix("#EXTINF:") {
            if let Some(v) = rest.split(',').next().and_then(|s| s.trim().parse::<f64>().ok()) {
                if v > 0.0 {
                    extinf_secs += v;
                }
            }
        }
    }
    (total_tag_secs.max(extinf_secs) * 1000.0) as u64
}

fn build_master_m3u8(base_dir: &str, variants: &[TranscodeSpec]) -> String {
    let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
    for v in variants {
        let url = format!("{base_dir}/{}/index-dvr.m3u8", v.folder);
        if let (Some(res), Some(fps)) = (v.resolution, v.frame_rate) {
            out.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={},RESOLUTION={res},FRAME-RATE={fps},VIDEO=\"{}\",NAME=\"{}\"\n{url}\n",
                v.bandwidth, v.folder, v.name
            ));
        } else {
            out.push_str(&format!(
                "#EXT-X-STREAM-INF:BANDWIDTH={},VIDEO=\"{}\",NAME=\"{}\"\n{url}\n",
                v.bandwidth, v.folder, v.name
            ));
        }
    }
    out
}

/// Pure-Rust RFC 3174 SHA-1 returning the first 20 lowercase hex chars (exact Twitch VOD CDN hash).
pub fn sha1_hex_20(data: &[u8]) -> String {
    let digest = sha1_bytes(data);
    let mut hex = String::with_capacity(20);
    for &b in &digest[..10] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Exact XtraPlus Android `VodRecoveryHelper.buildTimestampOffsets` parity:
/// radiates outward `[0, 1, -1, 2, -2, ..., max, -max]` so exact timestamps and small drifts hit first.
pub fn build_timestamp_offsets(max_offset_sec: i64) -> Vec<i64> {
    let clamped = max_offset_sec.max(0);
    let mut out = Vec::with_capacity((clamped as usize) * 2 + 1);
    out.push(0);
    for delta in 1..=clamped {
        out.push(delta);
        out.push(-delta);
    }
    out
}

/// Exact XtraPlus Android `VodRecoveryHelper.parseVodVodResponse` parity:
/// parses `https://api.vodvod.top/channels/@<login>` JSON array, deduplicates by StreamID,
/// sorts newest-first, and caps to `max_items`.
pub fn parse_vodvod_response(json_text: &str, max_items: usize) -> Vec<RecoveredStreamEntry> {
    let Ok(serde_json::Value::Array(arr)) = serde_json::from_str::<serde_json::Value>(json_text) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut parsed = Vec::new();
    for el in arr {
        let Some(obj) = el.as_object() else { continue };
        let meta = obj
            .get("Metadata")
            .and_then(|v| v.as_object())
            .unwrap_or(obj);
        let stream_id = meta
            .get("StreamID")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let start_iso = meta
            .get("StartTime")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if stream_id.is_empty() || start_iso.is_empty() || !seen.insert(stream_id.to_string()) {
            continue;
        }
        let Ok(dt) = chrono::DateTime::parse_from_rfc3339(start_iso) else {
            continue;
        };
        let epoch_sec = dt.timestamp();
        if epoch_sec <= 0 {
            continue;
        }
        let title = meta
            .get("TitleAtStart")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let duration_seconds = extract_vodvod_duration_secs(meta);
        parsed.push(RecoveredStreamEntry {
            stream_id: stream_id.to_string(),
            start_time_iso: start_iso.to_string(),
            start_epoch_sec: epoch_sec,
            title,
            duration_seconds,
        });
    }
    parsed.sort_by(|a, b| b.start_epoch_sec.cmp(&a.start_epoch_sec));
    parsed.truncate(max_items.max(1));
    parsed
}

fn extract_vodvod_duration_secs(meta: &serde_json::Map<String, serde_json::Value>) -> Option<u32> {
    let raw = meta.get("HlsDurationSeconds")?;
    let val = match raw {
        serde_json::Value::Object(map) => {
            if map.get("Valid").and_then(|v| v.as_bool()) == Some(false) {
                return None;
            }
            map.get("Float64")?.as_f64()?
        }
        serde_json::Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    if val.is_finite() && val > 0.0 {
        Some(val.round() as u32)
    } else {
        None
    }
}

/// Exact XtraPlus Android `VodRecoveryHelper.isPublishedVod` parity:
/// matches exact `video.id == stream_id`, embedded `_<stream_id>_` inside preview/thumbnail URLs,
/// or broadcast start timestamp within `tolerance_secs` (default 120s).
pub fn is_published_vod(
    entry: &RecoveredStreamEntry,
    published: &[VideoInfo],
    tolerance_secs: i64,
) -> bool {
    if published.is_empty() {
        return false;
    }
    let id_token = format!("_{}_", entry.stream_id);
    for v in published {
        if !v.id.trim().is_empty() && v.id.trim() == entry.stream_id {
            return true;
        }
        if v.thumbnail_url.contains(&id_token)
            || v.animated_preview_url
                .as_deref()
                .map(|s| s.contains(&id_token))
                .unwrap_or(false)
            || v.seek_previews_url
                .as_deref()
                .map(|s| s.contains(&id_token))
                .unwrap_or(false)
        {
            return true;
        }
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(v.created_at.trim()) {
            if (dt.timestamp() - entry.start_epoch_sec).abs() <= tolerance_secs {
                return true;
            }
        }
    }
    false
}

/// Fetches recent tracked broadcasts for `channel_login` from `api.vodvod.top` and excludes
/// any VODs that are already publicly listed on the channel's Videos tab.
pub async fn fetch_unlisted_streams(
    twitch: &TwitchClient,
    channel_login: &str,
) -> Result<Vec<RecoveredStreamEntry>, String> {
    let login = channel_login.trim().to_lowercase();
    if login.is_empty() {
        return Ok(Vec::new());
    }
    let api_url = format!("{VODVOD_API_BASE}{login}");
    let http = twitch.http().clone();
    let twitch_c = twitch.clone();
    let login_c = login.clone();

    let (vodvod_res, published_res) = tokio::join!(
        async move {
            let resp = http
                .get(&api_url)
                .header("Accept", "application/json")
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let status = resp.status();
            if status == StatusCode::NOT_FOUND {
                return Ok::<Vec<RecoveredStreamEntry>, String>(Vec::new());
            }
            if !status.is_success() {
                return Err(format!("HTTP {}", status.as_u16()));
            }
            let body = resp.text().await.map_err(|e| e.to_string())?;
            Ok(parse_vodvod_response(&body, MAX_RECOVER_RECENT_STREAMS))
        },
        async move {
            twitch_c
                .fetch_channel_videos_filtered(&login_c, "ARCHIVE", "TIME", 50)
                .await
                .unwrap_or_default()
        }
    );

    let entries = vodvod_res?;
    let unlisted: Vec<RecoveredStreamEntry> = entries
        .into_iter()
        .filter(|e| !is_published_vod(e, &published_res, 120))
        .collect();
    xtra_core::diag::info(
        "VOD",
        format!(
            "[recover:{login}] {} VOD non répertoriée(s) détectée(s) ({} publiées filtrées)",
            unlisted.len(),
            published_res.len()
        ),
    );
    Ok(unlisted)
}

/// On-demand unlisted VOD CDN prober (exact XtraPlus Android `VodRecoveryHelper.resolveRecoverableVod` parity):
/// checks offset `0` first across all 21 Twitch/CloudFront CDN domains, then radiates outward `±1..±30s`
/// in pairs with bounded concurrency (16), aborting all remaining probes immediately on first hit or cancel.
pub async fn probe_recoverable_vod(
    http: &reqwest::Client,
    channel_login: &str,
    stream_id: &str,
    start_epoch_sec: i64,
    cancel: Arc<AtomicBool>,
) -> Option<(String, String, usize)> {
    let login = channel_login.trim().to_lowercase();
    let sid = stream_id.trim();
    if login.is_empty() || sid.is_empty() || start_epoch_sec <= 0 {
        return None;
    }

    let offsets = build_timestamp_offsets(DEFAULT_RECOVER_MAX_OFFSET_SEC);
    // Wave 1: exact timestamp (offset = 0)
    let mut base_dir = probe_recover_wave(http, &login, sid, start_epoch_sec, &[0], &cancel).await;
    // Wave 2+: radiate outward in pairs (+1/-1, +2/-2, ...)
    if base_dir.is_none() {
        for chunk in offsets[1..].chunks(2) {
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            if let Some(hit) = probe_recover_wave(http, &login, sid, start_epoch_sec, chunk, &cancel).await {
                base_dir = Some(hit);
                break;
            }
        }
    }

    let found_dir = base_dir?;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let variants = probe_available_variants(http, &found_dir).await;
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let master_m3u8 = build_master_m3u8(&found_dir, &variants);
    xtra_core::diag::info(
        "VOD",
        format!(
            "[recover:{login}] VOD #{sid} récupérée -> {found_dir} ({} qualités)",
            variants.len()
        ),
    );
    Some((found_dir, master_m3u8, variants.len()))
}

async fn probe_recover_wave(
    http: &reqwest::Client,
    login: &str,
    stream_id: &str,
    start_epoch_sec: i64,
    offsets: &[i64],
    cancel: &Arc<AtomicBool>,
) -> Option<String> {
    if cancel.load(Ordering::Acquire) {
        return None;
    }
    let sem = Arc::new(Semaphore::new(RECOVER_PROBE_CONCURRENCY));
    let done_flag = Arc::new(AtomicBool::new(false));
    let done_notify = Arc::new(Notify::new());
    let winner: Arc<RwLock<Option<String>>> = Arc::new(RwLock::new(None));
    let mut handles = Vec::with_capacity(offsets.len() * VOD_DOMAINS.len());

    for &offset in offsets {
        let epoch = start_epoch_sec + offset;
        if epoch <= 0 {
            continue;
        }
        let slug = format!("{login}_{stream_id}_{epoch}");
        let hash20 = sha1_hex_20(slug.as_bytes());
        for &domain in VOD_DOMAINS {
            let base_dir = format!("{domain}/{hash20}_{slug}");
            let url = format!("{base_dir}/chunked/index-dvr.m3u8");
            let sem_c = sem.clone();
            let done_c = done_flag.clone();
            let notify_c = done_notify.clone();
            let cancel_c = cancel.clone();
            let winner_c = winner.clone();
            let client = http.clone();
            handles.push(tokio::spawn(async move {
                if done_c.load(Ordering::Acquire) || cancel_c.load(Ordering::Acquire) {
                    return;
                }
                let Ok(_permit) = sem_c.acquire().await else {
                    return;
                };
                if done_c.load(Ordering::Acquire) || cancel_c.load(Ordering::Acquire) {
                    return;
                }
                let ok = head_returns_200(&client, &url).await;
                if ok && !done_c.swap(true, Ordering::AcqRel) {
                    *winner_c.write() = Some(base_dir);
                    notify_c.notify_waiters();
                }
            }));
        }
    }

    // Wait until either first hit arrives, user cancels, or all wave tasks finish
    let cancel_watch = cancel.clone();
    let done_watch = done_flag.clone();
    let notify_watch = done_notify.clone();
    let cancel_poller = tokio::spawn(async move {
        while !done_watch.load(Ordering::Acquire) {
            if cancel_watch.load(Ordering::Acquire) {
                notify_watch.notify_waiters();
                break;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    });

    let all_done = async {
        for h in &mut handles {
            let _ = h.await;
        }
    };

    tokio::select! {
        _ = done_notify.notified() => {}
        _ = all_done => {}
    }

    done_flag.store(true, Ordering::Release);
    cancel_poller.abort();
    for h in handles {
        h.abort();
    }

    if cancel.load(Ordering::Acquire) {
        None
    } else {
        let out = winner.read().clone();
        out
    }
}

async fn head_returns_200(http: &reqwest::Client, url: &str) -> bool {
    match http.head(url).timeout(Duration::from_millis(2500)).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn sha1_bytes(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }

        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_rfc3174_vector() {
        assert_eq!(sha1_hex_20(b"abc"), "a9993e364706816aba3e");
    }

    #[test]
    fn parses_vodvod_response_and_filters_published_vods() {
        let sample = r#"[
            {"Metadata":{"StreamID":"1001","StartTime":"2026-12-10T20:00:00Z","TitleAtStart":"Hidden Stream","HlsDurationSeconds":{"Float64":7320.4,"Valid":true}}},
            {"Metadata":{"StreamID":"1002","StartTime":"2026-12-11T19:00:00Z","TitleAtStart":"Published Stream","HlsDurationSeconds":3600}},
            {"Metadata":{"StreamID":"1003","StartTime":"2026-12-12T18:00:00Z","TitleAtStart":"Published By Time","HlsDurationSeconds":{"Float64":0,"Valid":false}}}
        ]"#;
        let entries = parse_vodvod_response(sample, 25);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].stream_id, "1003");
        assert_eq!(entries[0].duration_seconds, None);
        assert_eq!(entries[2].stream_id, "1001");
        assert_eq!(entries[2].duration_seconds, Some(7320));

        let published = vec![
            VideoInfo {
                id: "99999".into(),
                channel_id: "1".into(),
                channel_login: "test".into(),
                channel_name: "Test".into(),
                title: "Pub".into(),
                game_name: "".into(),
                length_seconds: 3600,
                view_count: 10,
                created_at: "2026-12-01T00:00:00Z".into(),
                thumbnail_url: "https://static-cdn.jtvnw.net/cf_vods/d2/hash_test_1002_1765479600/thumb.jpg".into(),
                seek_previews_url: None,
                animated_preview_url: None,
                is_sub_only: false,
                resume_position_secs: 0,
            },
            VideoInfo {
                id: "88888".into(),
                channel_id: "1".into(),
                channel_login: "test".into(),
                channel_name: "Test".into(),
                title: "Pub2".into(),
                game_name: "".into(),
                length_seconds: 1800,
                view_count: 5,
                created_at: "2026-12-12T18:00:45Z".into(),
                thumbnail_url: "".into(),
                seek_previews_url: None,
                animated_preview_url: None,
                is_sub_only: false,
                resume_position_secs: 0,
            },
        ];
        assert!(is_published_vod(&entries[0], &published, 120)); // matched by ±120s timestamp
        assert!(is_published_vod(&entries[1], &published, 120)); // matched by _1002_ token
        assert!(!is_published_vod(&entries[2], &published, 120)); // truly unlisted!
        assert_eq!(build_timestamp_offsets(2), vec![0, 1, -1, 2, -2]);
    }
}
