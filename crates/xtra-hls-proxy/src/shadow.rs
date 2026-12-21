use crate::backup_policy::{self, BackupCandidate, BackupEngine};
use crate::m3u8::{
    classic_swap_playlist_has_ad, disable_delta_skipping, filter_master_portrait_and_variants,
    format_iso_ms, inspect_backup_media_playlist_clean_reason, lookup_stabilized_sn_url,
    parse_ad_pod_metadata, parse_media_playlist, pick_classic_swap_variant,
    promote_clean_twitch_prefetches, stabilize_media_sequence_urls, HlsSegment, MasterVariant,
    ParsedMediaPlaylist, PlaylistVerdict, SegmentClass,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use xtra_core::{AdblockMode, HlsProxyEntry};
use xtra_twitch::TwitchClient;

const BASE_WINDOW_SIZE: usize = 14;
const MAX_WINDOW_SIZE: usize = 24;
const MAX_INGEST_PER_PASS: usize = 3;
const MAX_EVICT_PER_PASS: usize = 3;
const SEEN_IDENTITY_LIMIT: usize = 600;
const PREROLL_WAIT_MS: u64 = 3_000;
const MIDROLL_WAIT_MS: u64 = 2_200;
const SHADOW_REFRESH_IDLE_MS: u64 = 4_000;
const SHADOW_REFRESH_HOT_MS: u64 = 1_000;
const SHADOW_STALE_ON_AD_MS: u64 = 800;
const SHADOW_FAST_REFRESH_TIMEOUT_MS: u64 = 1_200;
const SHADOW_HOT_WINDOW_MS: u64 = 90_000;
const SHADOW_MAX_AGE_MS: u64 = 15_000;
const SHADOW_MASTER_MAX_AGE_MS: u64 = 480_000;
const SHADOW_REQUEST_TIMEOUT_MS: u64 = 4_000;
/// Exact XtraPlus Android 1.4.22 `ExoPlayerService.kt` timeouts:
/// - 3.0s for direct VAFT players
/// - 5.0s for built-in last-resort public HLS proxies (prevents false timeouts from NA/AS/busy relays)
const SWAP_DIRECT_TIMEOUT_MS: u64 = 3_000;
const SWAP_LAST_RESORT_PROXY_TIMEOUT_MS: u64 = 5_000;
const QUALITY_ALIGN_COOLDOWN_MS: u64 = 15_000;
const CLEAN_STREAK_TO_RETURN: u8 = 3;
const MAX_HOLD_PASSES: u8 = 3;

/// Exact XtraPlus Android 1.4.22 `TvProxyStatus.kt` cooldown durations:
/// - Hard HTTP error: 10 minutes
/// - Slow/timed-out/429/502/503/504 fallback proxy: 45 seconds
pub const PROXY_FAIL_COOLDOWN: Duration = Duration::from_secs(10 * 60);
pub const PROXY_TRANSIENT_FAIL_COOLDOWN: Duration = Duration::from_secs(45);

/// Shared proxy/config context passed into unified Swap candidate probing.
/// `failed_proxies` maps lowercase host -> expiry `Instant` (matching Android 1.4.23 `TvProxyStatus.failedUntil`).
#[derive(Clone)]
pub struct BackupProbeContext {
    pub configured_proxies: Vec<HlsProxyEntry>,
    pub failed_proxies: Arc<parking_lot::RwLock<HashMap<String, Instant>>>,
    pub proxy_fail_cooldown: Duration,
    pub transient_fail_cooldown: Duration,
    pub low_latency: bool,
    pub supported_codecs: String,
    pub time_zone_id: Option<String>,
    pub include_signed_in_fallback: bool,
    /// Isolated HTTP client / connection pool for HLS proxies so direct Twitch sockets never mix with proxies.
    pub proxy_http: reqwest::Client,
}

impl Default for BackupProbeContext {
    fn default() -> Self {
        let proxy_http = reqwest::Client::builder()
            .pool_max_idle_per_host(4)
            .pool_idle_timeout(Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            configured_proxies: Vec::new(),
            failed_proxies: Arc::new(parking_lot::RwLock::new(HashMap::new())),
            proxy_fail_cooldown: PROXY_FAIL_COOLDOWN,
            transient_fail_cooldown: PROXY_TRANSIENT_FAIL_COOLDOWN,
            low_latency: true,
            supported_codecs: "av1,h265,h264".to_string(),
            time_zone_id: None,
            include_signed_in_fallback: false,
            proxy_http,
        }
    }
}

impl BackupProbeContext {
    pub fn is_proxy_failed(&self, host: &str) -> bool {
        self.is_proxy_failed_at(host, Instant::now())
    }

    pub fn is_proxy_failed_at(&self, host: &str, now: Instant) -> bool {
        let key = host.trim().to_ascii_lowercase();
        let failed = self.failed_proxies.read();
        failed.get(&key).map(|until| now < *until).unwrap_or(false)
    }

    pub fn mark_proxy_failed(&self, host: &str) {
        self.mark_proxy_failed_at(host, Instant::now());
    }

    pub fn mark_proxy_failed_at(&self, host: &str, now: Instant) {
        let key = host.trim().to_ascii_lowercase();
        if !key.is_empty() {
            self.failed_proxies
                .write()
                .insert(key, now + self.proxy_fail_cooldown);
        }
    }

    pub fn mark_proxy_transient_failed(&self, host: &str) {
        self.mark_proxy_transient_failed_at(host, Instant::now());
    }

    pub fn mark_proxy_transient_failed_at(&self, host: &str, now: Instant) {
        let key = host.trim().to_ascii_lowercase();
        if !key.is_empty() {
            let expiry = now + self.transient_fail_cooldown;
            let mut map = self.failed_proxies.write();
            map.entry(key)
                .and_modify(|existing| {
                    if expiry > *existing {
                        *existing = expiry;
                    }
                })
                .or_insert(expiry);
        }
    }

    /// Exact Android 1.4.22 `ExoPlayerService.recordFallbackProxyFailure`:
    /// - HTTP 403 -> geo-blocked for this channel only (kept available for other channels)
    /// - Timeout (0) / rate-limit (429) / gateway overload (502/503/504) -> 45s transient cooldown
    /// - Other hard HTTP errors -> standard 10-minute cooldown
    pub fn record_fallback_proxy_failure(
        &self,
        host: &str,
        http_status: u16,
        geo_blocked_out: &mut Vec<String>,
    ) {
        self.record_fallback_proxy_failure_at(host, http_status, geo_blocked_out, Instant::now());
    }

    pub fn record_fallback_proxy_failure_at(
        &self,
        host: &str,
        http_status: u16,
        geo_blocked_out: &mut Vec<String>,
        now: Instant,
    ) {
        match http_status {
            403 => geo_blocked_out.push(host.to_string()),
            0 | 429 | 502 | 503 | 504 => self.mark_proxy_transient_failed_at(host, now),
            _ => self.mark_proxy_failed_at(host, now),
        }
    }
}

/// Legacy constant retained for internal helper compatibility.
#[allow(dead_code)]
pub const SHADOW_PLAYER_TYPES: &[(&str, &str, bool)] = &[
    ("web", "frontpage", false),
    ("web", "embed", false),
    ("web", "thunderdome", false),
    ("android", "autoplay", true),
    ("web", "picture-by-picture", false),
];

/// Exact XtraPlus Android exponential warm backoff (`TvShadowAdblock.kt:1810-1813`):
/// 1 failure -> 10s, 2 -> 20s, 3 -> 40s, 4+ -> 60s.
#[allow(dead_code)]
pub fn shadow_warm_backoff_ms(consecutive_failures: u32) -> u64 {
    let shift = consecutive_failures.saturating_sub(1).min(3);
    (10_000u64 << shift).min(60_000)
}

pub struct ResolvedSwapBackup {
    pub master_url: String,
    pub filtered_master: String,
    pub best_variant: MasterVariant,
    pub source_label: String,
    pub candidate_key: String,
    pub is_proxy: bool,
    pub proxy_host: Option<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ContinuityFloor {
    pub min_media_seq: u64,
    pub min_end_seq: u64,
    pub min_disc_seq: u64,
    pub min_disc_seq_for_reset: u64,
}

#[derive(Clone)]
struct WindowSegment {
    uri: String,
    duration_sec: f64,
    pdt_iso: Option<String>,
    identity_ms: Option<i64>,
    identity_key: String,
    has_discontinuity: bool,
    map_line: Option<String>,
    key_line: Option<String>,
    byte_range_line: Option<String>,
}

/// Exact Rust port of XtraPlus Android `TvShadowAdblock.ContinuityWindow`.
pub struct ContinuityWindow {
    window: VecDeque<WindowSegment>,
    seen_order: VecDeque<String>,
    seen_set: HashSet<String>,
    seen_uri_order: VecDeque<String>,
    seen_uri_set: HashSet<String>,
    seen_pdt_ms: VecDeque<(i64, i64)>,

    pub media_sequence: Option<u64>,
    pub discontinuity_sequence: u64,
    pub active_source_id: Option<String>,
    current_window_limit: usize,
    pub has_seen_content: bool,
    pub consecutive_clean_primary: u8,
    pub consecutive_hold_passes: u8,
    pub splice_count: u32,
    pub last_served_start_ms: Option<i64>,
    pub last_served_end_ms: Option<i64>,
    last_variant_url: Option<String>,
    pub last_clean_snapshot: Option<ParsedMediaPlaylist>,
}

impl ContinuityWindow {
    pub fn new() -> Self {
        Self {
            window: VecDeque::with_capacity(MAX_WINDOW_SIZE + 4),
            seen_order: VecDeque::with_capacity(SEEN_IDENTITY_LIMIT + 16),
            seen_set: HashSet::with_capacity(SEEN_IDENTITY_LIMIT * 2),
            seen_uri_order: VecDeque::with_capacity(SEEN_IDENTITY_LIMIT + 16),
            seen_uri_set: HashSet::with_capacity(SEEN_IDENTITY_LIMIT * 2),
            seen_pdt_ms: VecDeque::with_capacity(SEEN_IDENTITY_LIMIT + 16),
            media_sequence: None,
            discontinuity_sequence: 0,
            active_source_id: None,
            current_window_limit: BASE_WINDOW_SIZE,
            has_seen_content: false,
            consecutive_clean_primary: 0,
            consecutive_hold_passes: 0,
            splice_count: 0,
            last_served_start_ms: None,
            last_served_end_ms: None,
            last_variant_url: None,
            last_clean_snapshot: None,
        }
    }

    pub fn reset(&mut self) {
        self.window.clear();
        self.seen_order.clear();
        self.seen_set.clear();
        self.seen_uri_order.clear();
        self.seen_uri_set.clear();
        self.seen_pdt_ms.clear();
        self.media_sequence = None;
        self.discontinuity_sequence = 0;
        self.active_source_id = None;
        self.current_window_limit = BASE_WINDOW_SIZE;
        self.has_seen_content = false;
        self.consecutive_clean_primary = 0;
        self.consecutive_hold_passes = 0;
        self.splice_count = 0;
        self.last_served_start_ms = None;
        self.last_served_end_ms = None;
        self.last_variant_url = None;
        self.last_clean_snapshot = None;
    }

    pub fn is_empty(&self) -> bool {
        self.window.is_empty()
    }

    pub fn len(&self) -> usize {
        self.window.len()
    }

    pub fn discontinuity_count(&self) -> usize {
        self.window.iter().filter(|w| w.has_discontinuity).count()
    }

    /// Exact port of `TvShadowAdblock.ContinuityWindow.enforceContinuityFloor`:
    /// guarantees `media_sequence` and `media_sequence + window.len()` NEVER regress across
    /// passthrough -> window -> reset transitions (prevents hls.js stalls & rollbacks!).
    pub fn enforce_continuity_floor(&mut self, floor: ContinuityFloor) {
        if self.window.is_empty() || floor.min_end_seq == 0 {
            return;
        }
        let min_seq_for_end = floor.min_end_seq.saturating_sub(self.window.len() as u64);
        let required_seq = floor.min_media_seq.max(min_seq_for_end);
        let cur_seq = self.media_sequence.unwrap_or(0);
        if cur_seq < required_seq {
            self.media_sequence = Some(required_seq);
        }
        if self.discontinuity_sequence < floor.min_disc_seq {
            self.discontinuity_sequence = floor.min_disc_seq;
        }
    }

    pub fn note_hold_pass(&mut self, is_hold: bool) -> u8 {
        if is_hold {
            self.consecutive_hold_passes = self.consecutive_hold_passes.saturating_add(1);
        } else {
            self.consecutive_hold_passes = 0;
        }
        self.consecutive_hold_passes
    }

    pub fn note_clean_primary(&mut self, is_clean: bool) {
        if is_clean {
            self.consecutive_clean_primary = self.consecutive_clean_primary.saturating_add(1);
        } else {
            self.consecutive_clean_primary = 0;
        }
    }

    pub fn record_clean_snapshot(&mut self, parsed: ParsedMediaPlaylist) {
        self.last_clean_snapshot = Some(parsed);
        self.has_seen_content = true;
        self.consecutive_clean_primary = self.consecutive_clean_primary.saturating_add(1);
    }

    pub fn on_quality_switch(&mut self, new_variant_url: &str, incoming: &ParsedMediaPlaylist) {
        if let Some(ref prev_url) = self.last_variant_url {
            if prev_url != new_variant_url {
                self.last_clean_snapshot = None;
                if !self.window.is_empty() {
                    let old_seq_end = self.media_sequence.unwrap_or(0) + self.window.len() as u64;
                    let old_disc_count =
                        self.window.iter().filter(|w| w.has_discontinuity).count() as u64;
                    let match_idx = incoming.segments.first().and_then(|first| {
                        let key = segment_identity_key(first);
                        self.window.iter().position(|w| w.identity_key == key)
                    });
                    if let Some(idx) = match_idx {
                        let dropped_disc = self
                            .window
                            .iter()
                            .take(idx)
                            .filter(|w| w.has_discontinuity)
                            .count() as u64;
                        self.media_sequence = Some(self.media_sequence.unwrap_or(0) + idx as u64);
                        self.discontinuity_sequence += dropped_disc;
                    } else {
                        self.media_sequence = Some(old_seq_end);
                        self.discontinuity_sequence += old_disc_count;
                    }
                    self.window.clear();
                    self.seen_order.clear();
                    self.seen_set.clear();
                    self.seen_uri_order.clear();
                    self.seen_uri_set.clear();
                    self.seen_pdt_ms.clear();
                    self.active_source_id = None;
                    self.last_served_start_ms = None;
                    self.last_served_end_ms = None;
                    self.current_window_limit = BASE_WINDOW_SIZE;
                }
            }
        }
        self.last_variant_url = Some(new_variant_url.to_string());
    }

    /// Exact port of `TvShadowAdblock.ContinuityWindow.ingest`:
    /// - URI-anchored alignment FIRST (ignoring CDN edge hostname!)
    /// - Zero `#EXT-X-DISCONTINUITY` when URI-anchored on matching codec/container/map!
    /// - Strict `MAX_INGEST_PER_PASS = 3` and `MAX_EVICT_PER_PASS = 3`!
    #[allow(clippy::too_many_arguments)]
    pub fn ingest(
        &mut self,
        source_id: &str,
        segments: &[HlsSegment],
        source_media_sequence: u64,
        source_discontinuity_sequence: u64,
        primary_codec: &str,
        primary_container: &str,
        shadow_codec: &str,
        shadow_container: &str,
    ) -> usize {
        let non_ad: Vec<&HlsSegment> = segments
            .iter()
            .filter(|s| s.class != SegmentClass::Ad)
            .collect();
        if non_ad.is_empty() {
            return 0;
        }
        self.has_seen_content = true;

        let first_pass = self.media_sequence.is_none();
        if first_pass {
            self.media_sequence = Some(source_media_sequence);
            self.discontinuity_sequence = source_discontinuity_sequence;
        }

        let source_changed = self
            .active_source_id
            .as_deref()
            .map(|prev| prev != source_id)
            .unwrap_or(false);
        let prev_last_end_ms = self.last_served_end_ms;

        // URI-anchored alignment when switching sources: Twitch primary & shadow share identical
        // `/v1/segment/<id>` origin paths even across different edge servers and drifted PDT clocks!
        let last_window_uri_key = self.window.back().map(|w| segment_uri_key(&w.uri));
        let mut last_seen_uri_idx: Option<usize> = None;
        if !first_pass && source_changed {
            for (i, seg) in non_ad.iter().enumerate() {
                if self.seen_uri_set.contains(&segment_uri_key(&seg.uri)) {
                    last_seen_uri_idx = Some(i);
                }
            }
        }
        let uri_anchored_to_window_tail = match (last_seen_uri_idx, last_window_uri_key.as_deref()) {
            (Some(idx), Some(tail_key)) => segment_uri_key(&non_ad[idx].uri) == tail_key,
            _ => false,
        };

        let mut fresh: Vec<&HlsSegment> = Vec::with_capacity(non_ad.len());
        let mut rejected_by_pdt: Vec<&HlsSegment> = Vec::with_capacity(non_ad.len());
        let mut rejected_count = 0usize;

        if let (Some(idx), true) = (last_seen_uri_idx, uri_anchored_to_window_tail) {
            for &seg in &non_ad[idx + 1..] {
                if self.seen_uri_set.contains(&segment_uri_key(&seg.uri)) {
                    continue;
                }
                fresh.push(seg);
            }
        } else {
            let start_idx = last_seen_uri_idx.map(|i| i + 1).unwrap_or(0);
            for &seg in &non_ad[start_idx..] {
                if self.is_already_seen(seg) {
                    continue;
                }
                if !first_pass {
                    if let (Some(floor_ms), Some(seg_pdt)) = (prev_last_end_ms, seg.pdt_ms) {
                        let seg_dur_ms = ((seg.duration_sec * 1000.0).round() as i64).max(1000);
                        let tol_ms = ((seg_dur_ms as f64 * 0.45).round() as i64).max(450);
                        if seg_pdt < floor_ms - tol_ms {
                            rejected_by_pdt.push(seg);
                            rejected_count += 1;
                            continue;
                        }
                    }
                }
                fresh.push(seg);
            }

            // Anti-stall guard: exact Android `TvShadowAdblock.kt:936-946`:
            // if switching sources and every segment was rejected by > 4s clock skew,
            // re-anchor at the new source's newest 2 live-edge segments instead of stalling!
            if !first_pass && source_changed && fresh.is_empty() && !rejected_by_pdt.is_empty() {
                if let (Some(floor_ms), Some(newest_pdt)) =
                    (prev_last_end_ms, rejected_by_pdt.last().and_then(|s| s.pdt_ms))
                {
                    if newest_pdt < floor_ms - 4_000 {
                        let candidates: Vec<&HlsSegment> = rejected_by_pdt
                            .iter()
                            .copied()
                            .filter(|s| !self.seen_uri_set.contains(&segment_uri_key(&s.uri)))
                            .collect();
                        let skip = candidates.len().saturating_sub(2);
                        fresh.extend_from_slice(&candidates[skip..]);
                    } else {
                        for seg in rejected_by_pdt {
                            self.mark_seen(seg);
                        }
                    }
                } else {
                    for seg in rejected_by_pdt {
                        self.mark_seen(seg);
                    }
                }
            } else {
                for seg in rejected_by_pdt {
                    self.mark_seen(seg);
                }
            }
        }

        // Minimize |delta| on boundary overlap
        if !first_pass && !uri_anchored_to_window_tail && fresh.len() >= 2 {
            if let (Some(prev_end), Some(first_pdt), Some(second_pdt)) =
                (prev_last_end_ms, fresh[0].pdt_ms, fresh[1].pdt_ms)
            {
                if first_pdt < prev_end
                    && (second_pdt - prev_end).abs() <= (first_pdt - prev_end).abs()
                {
                    let skipped = fresh.remove(0);
                    self.mark_seen(skipped);
                }
            }
        }

        if fresh.is_empty() {
            return 0;
        }

        let to_append: Vec<&HlsSegment> = if first_pass {
            let skip = fresh.len().saturating_sub(BASE_WINDOW_SIZE);
            if skip > 0 {
                if let Some(ref mut ms) = self.media_sequence {
                    *ms += skip as u64;
                }
            }
            for &seg in &fresh {
                self.mark_seen(seg);
            }
            fresh[skip..].to_vec()
        } else {
            if source_changed {
                // Exact Android `TvShadowAdblock.kt:975-981`:
                // Reset old server's PDT clock cache on source switch while keeping `seen_uri_set` intact
                // so a drifted shadow PDT clock never falsely drops primary's next segment 2s later!
                self.seen_pdt_ms.clear();
                self.seen_set.clear();
                self.seen_order.clear();
            }
            let take_n = fresh.len().min(MAX_INGEST_PER_PASS);
            let slice = fresh[..take_n].to_vec();
            for &seg in &slice {
                self.mark_seen(seg);
            }
            slice
        };

        // Seamless continuation: omit EXT-X-DISCONTINUITY when URI-anchored directly onto previous tail
        // on the same codec/container/init-map!
        let seamless_continuation = if let (true, Some(prev_tail), Some(first_new)) =
            (source_changed, self.window.back(), to_append.first())
        {
            uri_anchored_to_window_tail
                && map_line_key(first_new.map_line.as_deref())
                    == map_line_key(prev_tail.map_line.as_deref())
                && first_new.key_line == prev_tail.key_line
                && (primary_codec.is_empty()
                    || shadow_codec.is_empty()
                    || primary_codec == shadow_codec)
                && (primary_container.is_empty()
                    || shadow_container.is_empty()
                    || primary_container == shadow_container)
        } else {
            false
        };
        let need_discontinuity = source_changed && !seamless_continuation;

        if source_changed {
            self.current_window_limit = MAX_WINDOW_SIZE;
            self.splice_count = self.splice_count.saturating_add(1);
        } else if self.current_window_limit > BASE_WINDOW_SIZE {
            self.current_window_limit = (self.current_window_limit - 1).max(BASE_WINDOW_SIZE);
        }

        let inserted_count = to_append.len();
        for (idx, seg) in to_append.into_iter().enumerate() {
            let disc = need_discontinuity && idx == 0 && !self.window.is_empty();
            let seg_dur_ms = ((seg.duration_sec * 1000.0).round() as i64).max(1);
            let seg_pdt_ms = seg.pdt_ms.or(self.last_served_end_ms);
            self.window.push_back(WindowSegment {
                uri: seg.uri.clone(),
                duration_sec: seg.duration_sec,
                pdt_iso: seg.pdt_iso.clone(),
                identity_ms: seg_pdt_ms,
                identity_key: segment_identity_key(seg),
                has_discontinuity: disc,
                map_line: seg.map_line.clone(),
                key_line: seg.key_line.clone(),
                byte_range_line: seg.byte_range_line.clone(),
            });
            if let Some(p) = seg_pdt_ms {
                let end = p + seg_dur_ms;
                self.last_served_start_ms = Some(p);
                self.last_served_end_ms = Some(end);
            }
        }

        self.active_source_id = Some(source_id.to_string());

        let mut evicted = 0usize;
        while self.window.len() > self.current_window_limit && evicted < MAX_EVICT_PER_PASS {
            if let Some(dropped) = self.window.pop_front() {
                if let Some(ref mut ms) = self.media_sequence {
                    *ms += 1;
                }
                if dropped.has_discontinuity {
                    self.discontinuity_sequence += 1;
                }
                evicted += 1;
            }
        }

        if source_changed || rejected_count > 0 || need_discontinuity {
            let short_src = if source_id.starts_with("shadow@") {
                "shadow"
            } else {
                source_id
            };
            xtra_core::diag::info(
                "ADBLOCK",
                format!(
                    "Window ingest src={short_src} switched={source_changed} anchored={uri_anchored_to_window_tail} disc={need_discontinuity} +{}segs rej_pdt={rejected_count} seq={} dseq={} win={}",
                    inserted_count,
                    self.media_sequence.unwrap_or(0),
                    self.discontinuity_sequence,
                    self.window.len()
                ),
            );
        }

        inserted_count
    }

    pub fn emit(&self, primary_headers: &[String], active_map_fallback: Option<&str>) -> String {
        let mut out = String::with_capacity(2048);
        let mut has_extm3u = false;
        let mut has_version = false;

        for line in primary_headers {
            let t = line.trim();
            if t == "#EXTM3U" {
                has_extm3u = true;
            }
            if t.starts_with("#EXT-X-VERSION:") {
                has_version = true;
            }
            if t.starts_with("#EXT-X-TARGETDURATION:")
                || t.starts_with("#EXT-X-MEDIA-SEQUENCE:")
                || t.starts_with("#EXT-X-DISCONTINUITY-SEQUENCE:")
            {
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        if !has_extm3u {
            out.insert_str(0, "#EXTM3U\n");
        }
        if !has_version {
            out.push_str("#EXT-X-VERSION:3\n");
        }
        // Always emit true max segment duration (2s on live Twitch segments instead of Twitch's inflated 6s!)
        // so hls.js refreshes every 2s and keeps liveSyncPosition at 2s/3s instead of clamping to 6s!
        let max_dur = self
            .window
            .iter()
            .map(|s| s.duration_sec.round() as u32)
            .max()
            .unwrap_or(2)
            .max(2);
        out.push_str(&format!("#EXT-X-TARGETDURATION:{max_dur}\n"));
        out.push_str(&format!(
            "#EXT-X-MEDIA-SEQUENCE:{}\n",
            self.media_sequence.unwrap_or(0)
        ));
        if self.discontinuity_sequence > 0 || self.splice_count > 0 {
            out.push_str(&format!(
                "#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
                self.discontinuity_sequence
            ));
        }
        if self.splice_count == 0
            && self
                .active_source_id
                .as_deref()
                .map(|s| s.starts_with("shadow@"))
                .unwrap_or(false)
            && self.window.len() >= 4
        {
            out.push_str("#EXT-X-START:TIME-OFFSET=-4.0,PRECISE=NO\n");
        }

        let mut current_map: Option<&str> = None;
        let mut current_key: Option<&str> = None;
        for (idx, seg) in self.window.iter().enumerate() {
            if seg.has_discontinuity {
                out.push_str("#EXT-X-DISCONTINUITY\n");
                if let Some(ref m) = seg.map_line {
                    out.push_str(m);
                    out.push('\n');
                    current_map = Some(m.as_str());
                } else {
                    current_map = None;
                }
            } else if idx == 0 {
                let first_map = seg.map_line.as_deref().or(active_map_fallback);
                if let Some(m) = first_map {
                    out.push_str(m);
                    out.push('\n');
                    current_map = Some(m);
                }
            } else if let Some(ref m) = seg.map_line {
                if current_map != Some(m.as_str()) {
                    out.push_str(m);
                    out.push('\n');
                    current_map = Some(m.as_str());
                }
            }

            if let Some(ref k) = seg.key_line {
                if current_key != Some(k.as_str()) {
                    out.push_str(k);
                    out.push('\n');
                    current_key = Some(k.as_str());
                }
            }
            if let Some(ref pdt) = seg.pdt_iso {
                out.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
            } else if let Some(ms) = seg.identity_ms {
                let iso = format_iso_ms(ms);
                if !iso.is_empty() {
                    out.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{iso}\n"));
                }
            }
            if let Some(ref br) = seg.byte_range_line {
                out.push_str(br);
                out.push('\n');
            }
            out.push_str(&format!(
                "#EXTINF:{:.3},live\n{}\n",
                seg.duration_sec, seg.uri
            ));
        }
        out
    }

    fn is_already_seen(&self, seg: &HlsSegment) -> bool {
        if self.seen_uri_set.contains(&segment_uri_key(&seg.uri)) {
            return true;
        }
        let key = segment_identity_key(seg);
        if self.seen_set.contains(&key) {
            return true;
        }
        let Some(pdt) = seg.pdt_ms else {
            return false;
        };
        let threshold_ms = ((seg.duration_sec * 1000.0 * 0.45).round() as i64).max(450);
        for &(seen_ms, seen_dur) in &self.seen_pdt_ms {
            let tol = threshold_ms.min(((seen_dur as f64 * 0.45).round() as i64).max(450));
            if (pdt - seen_ms).abs() <= tol {
                return true;
            }
        }
        false
    }

    fn mark_seen(&mut self, seg: &HlsSegment) {
        let uri_key = segment_uri_key(&seg.uri);
        if self.seen_uri_set.insert(uri_key.clone()) {
            self.seen_uri_order.push_back(uri_key);
            if self.seen_uri_order.len() > SEEN_IDENTITY_LIMIT {
                if let Some(old) = self.seen_uri_order.pop_front() {
                    self.seen_uri_set.remove(&old);
                }
            }
        }
        let key = segment_identity_key(seg);
        if self.seen_set.insert(key.clone()) {
            self.seen_order.push_back(key);
            if self.seen_order.len() > SEEN_IDENTITY_LIMIT {
                if let Some(old) = self.seen_order.pop_front() {
                    self.seen_set.remove(&old);
                }
            }
        }
        if let Some(pdt) = seg.pdt_ms {
            let dur_ms = ((seg.duration_sec * 1000.0).round() as i64).max(1000);
            self.seen_pdt_ms.push_back((pdt, dur_ms));
            if self.seen_pdt_ms.len() > SEEN_IDENTITY_LIMIT {
                self.seen_pdt_ms.pop_front();
            }
        }
    }
}

fn segment_identity_key(seg: &HlsSegment) -> String {
    if let Some(ms) = seg.pdt_ms {
        format!("pdt:{ms}")
    } else {
        segment_uri_key(&seg.uri)
    }
}

pub fn segment_uri_key(uri: &str) -> String {
    let clean = uri.trim().split('?').next().unwrap_or("");
    if let Some(idx) = clean.find("/v1/segment/") {
        format!("seg:{}", &clean[idx + "/v1/segment/".len()..])
    } else {
        format!("uri:{clean}")
    }
}

fn map_line_key(map_line: Option<&str>) -> Option<String> {
    let line = map_line?.trim();
    if line.is_empty() {
        return None;
    }
    let Some(start) = line.find("URI=\"") else {
        return Some(line.to_string());
    };
    let rest = &line[start + 5..];
    let Some(end) = rest.find('"') else {
        return Some(line.to_string());
    };
    let uri = &rest[..end];
    let tail = rest[end + 1..].trim();
    Some(format!("{}|{tail}", segment_uri_key(uri)))
}

/// Exact port of XtraPlus Android `TvShadowAdblock.buildCleanSnapshotSeedSegments`:
/// when `include_prefetch` is true (low-latency mode with promoted `#EXT-X-TWITCH-PREFETCH`),
/// appends clean 2.0s prefetch segments to the snapshot seed so transitioning into `ContinuityWindow`
/// preserves strictly monotonic sequence numbers (zero regression, zero freeze).
fn build_clean_snapshot_seed_segments(
    snap: &ParsedMediaPlaylist,
    include_prefetch: bool,
) -> Vec<HlsSegment> {
    if !include_prefetch
        || snap.prefetch_lines.is_empty()
        || snap.prefetch_ad_count > 0
        || snap.segments.is_empty()
    {
        return snap.segments.clone();
    }
    let mut out = Vec::with_capacity(snap.segments.len() + snap.prefetch_lines.len());
    out.extend(snap.segments.iter().cloned());
    let Some(last_seg) = snap.segments.last() else {
        return out;
    };
    // Promote up to 2 clean prefetches on both TS and CMAF multi-moof fMP4 (matching promote_clean_twitch_prefetches)
    let max_prefetch = 2usize;
    let mut next_pdt_ms = last_seg
        .pdt_ms
        .map(|p| p + (last_seg.duration_sec * 1000.0).round().max(1.0) as i64);
    for pref_line in snap.prefetch_lines.iter().take(max_prefetch) {
        let pref_uri = pref_line
            .trim()
            .strip_prefix("#EXT-X-TWITCH-PREFETCH:")
            .unwrap_or("")
            .trim();
        if pref_uri.is_empty() {
            continue;
        }
        let lower = pref_uri.to_ascii_lowercase();
        if lower.contains("/stitched/")
            || lower.contains("amazon-adsystem")
            || lower.contains("/ad/")
            || lower.contains("/ads/")
            || lower.contains("adsegment")
        {
            break;
        }
        let pdt_ms = next_pdt_ms;
        out.push(HlsSegment {
            uri: pref_uri.to_string(),
            duration_sec: 2.0,
            title: "live".to_string(),
            pdt_iso: pdt_ms.map(format_iso_ms).filter(|s| !s.is_empty()),
            pdt_ms,
            map_line: snap.active_map_line.clone().or_else(|| last_seg.map_line.clone()),
            key_line: last_seg.key_line.clone(),
            byte_range_line: None,
            has_discontinuity: false,
            class: SegmentClass::Content,
        });
        next_pdt_ms = pdt_ms.map(|p| p + 2_000);
    }
    out
}

/// Exact port of `TvShadowAdblock.pickShadowVariant`.
pub fn pick_shadow_variant(
    variants: &[MasterVariant],
    target_meta: Option<&MasterVariant>,
    target_height: u32,
) -> Option<MasterVariant> {
    if variants.is_empty() {
        return None;
    }
    let desired_codec = target_meta.map(|m| m.video_codec_family()).unwrap_or("");
    let pool: Vec<&MasterVariant> = if !desired_codec.is_empty() {
        let matched: Vec<&MasterVariant> = variants
            .iter()
            .filter(|v| v.video_codec_family() == desired_codec)
            .collect();
        if matched.is_empty() {
            return None;
        }
        matched
    } else {
        variants.iter().collect()
    };

    let eff_height = target_meta
        .map(|m| m.height)
        .filter(|&h| h > 0)
        .unwrap_or(target_height);
    let eff_width = target_meta.map(|m| m.width).unwrap_or(0);
    let eff_fps = target_meta.map(|m| m.frame_rate).unwrap_or(0.0);

    if eff_height == 0 {
        return pool.into_iter().max_by_key(|v| v.bandwidth).cloned();
    }

    pool.into_iter()
        .min_by(|a, b| {
            let dh_a = (a.height as i64 - eff_height as i64).abs();
            let dh_b = (b.height as i64 - eff_height as i64).abs();
            let dw_a = if eff_width > 0 && a.width > 0 {
                (a.width as i64 - eff_width as i64).abs()
            } else {
                0
            };
            let dw_b = if eff_width > 0 && b.width > 0 {
                (b.width as i64 - eff_width as i64).abs()
            } else {
                0
            };
            let df_a = if eff_fps > 0.0 && a.frame_rate > 0.0 {
                ((a.frame_rate - eff_fps).abs() * 10.0) as i64
            } else {
                0
            };
            let df_b = if eff_fps > 0.0 && b.frame_rate > 0.0 {
                ((b.frame_rate - eff_fps).abs() * 10.0) as i64
            } else {
                0
            };
            dh_a.cmp(&dh_b)
                .then(dw_a.cmp(&dw_b))
                .then(df_a.cmp(&df_b))
                .then(b.bandwidth.cmp(&a.bandwidth))
        })
        .cloned()
}

/// Per-channel Swap+ (TvShadowAdblock) & Swap-observer session state.
pub struct ChannelShadowState {
    pub channel: String,
    pub window: ContinuityWindow,
    pub target_height: u32,
    pub primary_variant_meta: Option<MasterVariant>,
    pub last_primary_ad_at: Option<Instant>,
    pub last_primary_access_at: Instant,

    // Shadow state (pre-warmed + continuously refreshed in background!)
    pub shadow_master_variants: Vec<MasterVariant>,
    pub shadow_master_fetched_at: Option<Instant>,
    pub shadow_variant_url: Option<String>,
    pub shadow_variant_meta: Option<MasterVariant>,
    pub shadow_player_type: Option<String>,
    pub shadow_parsed: Option<ParsedMediaPlaylist>,
    pub shadow_fetched_at: Option<Instant>,
    pub bg_loop_running: bool,
    pub bg_stop_requested: bool,
    pub bg_generation: u64,
    pub warm_in_flight: bool,
    pub consecutive_warm_failures: u32,
    pub warm_backoff_until: Option<Instant>,
    pub last_quality_align_at: Option<Instant>,
    pub checked_first_playlist: bool,
    pub continuity_floor: ContinuityFloor,
    pub swap_backup_locked: bool,
    pub geo_blocked_proxies: HashSet<String>,
    pub failed_candidates_this_break: HashSet<String>,
    pub active_backup_candidate_key: Option<String>,
    pub active_backup_is_proxy: bool,
    pub active_backup_proxy_host: Option<String>,

    // Ad pod & UI telemetry
    pub ad_times_cache: HashMap<String, (i64, i64)>,
    pub ad_started_at: Option<Instant>,
    pub in_ad_break: bool,
    pub swap_needs_backup: bool,
    pub ads_blocked_count: u32,
    pub current_ad_index: u32,
    pub total_ads_in_break: u32,
    pub ad_total_secs: u32,
    pub ad_remaining_secs: u32,
    pub ad_progress_pct: u8,
    pub ad_start_wall_ms: i64,
    pub ad_end_wall_ms: i64,
    pub ad_roll_type: String,
    pub shadow_source_label: String,
    pub shadow_quality_label: String,
    pub prefetch_segments: u8,
}

impl ChannelShadowState {
    pub fn new(channel: &str) -> Self {
        Self {
            channel: channel.to_string(),
            window: ContinuityWindow::new(),
            target_height: 1080,
            primary_variant_meta: None,
            last_primary_ad_at: None,
            last_primary_access_at: Instant::now(),
            shadow_master_variants: Vec::new(),
            shadow_master_fetched_at: None,
            shadow_variant_url: None,
            shadow_variant_meta: None,
            shadow_player_type: None,
            shadow_parsed: None,
            shadow_fetched_at: None,
            bg_loop_running: false,
            bg_stop_requested: false,
            bg_generation: 0,
            warm_in_flight: false,
            consecutive_warm_failures: 0,
            warm_backoff_until: None,
            last_quality_align_at: None,
            checked_first_playlist: false,
            continuity_floor: ContinuityFloor::default(),
            swap_backup_locked: false,
            geo_blocked_proxies: HashSet::new(),
            failed_candidates_this_break: HashSet::new(),
            active_backup_candidate_key: None,
            active_backup_is_proxy: false,
            active_backup_proxy_host: None,
            ad_times_cache: HashMap::new(),
            ad_started_at: None,
            in_ad_break: false,
            swap_needs_backup: false,
            ads_blocked_count: 0,
            current_ad_index: 0,
            total_ads_in_break: 0,
            ad_total_secs: 0,
            ad_remaining_secs: 0,
            ad_progress_pct: 0,
            ad_start_wall_ms: 0,
            ad_end_wall_ms: 0,
            ad_roll_type: String::new(),
            shadow_source_label: String::new(),
            shadow_quality_label: String::new(),
            prefetch_segments: 0,
        }
    }

    pub fn is_shadow_fresh(&self) -> bool {
        self.shadow_parsed.is_some()
            && self.shadow_variant_url.is_some()
            && self
                .shadow_fetched_at
                .map(|t| t.elapsed().as_millis() < SHADOW_MAX_AGE_MS as u128)
                .unwrap_or(false)
    }

    pub fn invalidate_shadow(&mut self) {
        self.shadow_variant_url = None;
        self.shadow_variant_meta = None;
        self.shadow_parsed = None;
        self.shadow_fetched_at = None;
    }

    fn update_ad_pod_telemetry(
        &mut self,
        raw_text: &str,
        parsed: &ParsedMediaPlaylist,
        is_initial: bool,
    ) {
        let now_wall_ms = chrono::Utc::now().timestamp_millis();
        let live_edge_ms = parsed.segments.last().and_then(|s| {
            s.pdt_ms
                .map(|p| p + (s.duration_sec * 1000.0).round() as i64)
        });
        let pod = parse_ad_pod_metadata(
            raw_text,
            live_edge_ms,
            now_wall_ms,
            &mut self.ad_times_cache,
        );

        let started = *self.ad_started_at.get_or_insert_with(Instant::now);
        let elapsed_local = started.elapsed().as_secs_f64();

        if let Some(p) = pod {
            if p.length > 0 {
                self.total_ads_in_break = p.length;
                self.current_ad_index = p.position.clamp(1, p.length);
            }
            if let Some(ref roll) = p.roll_type {
                self.ad_roll_type = roll.clone();
            }
            if let (Some(start_ms), Some(end_ms)) = (p.start_wall_ms, p.end_wall_ms) {
                let total_ms = (end_ms - start_ms).max(1000);
                let rem_ms = (end_ms - now_wall_ms).max(0);
                let done_ms = (now_wall_ms - start_ms).clamp(0, total_ms);
                self.ad_start_wall_ms = start_ms;
                self.ad_end_wall_ms = end_ms;
                self.ad_total_secs = (total_ms as f64 / 1000.0).round() as u32;
                self.ad_remaining_secs = (rem_ms as f64 / 1000.0).ceil() as u32;
                self.ad_progress_pct =
                    ((done_ms as f64 / total_ms as f64) * 100.0).clamp(2.0, 99.0) as u8;
                return;
            }
        }

        if self.ad_roll_type.is_empty() {
            self.ad_roll_type = if is_initial {
                "preroll".to_string()
            } else {
                "midroll".to_string()
            };
        }
        if self.ad_total_secs > 0 {
            let total_f = self.ad_total_secs as f64;
            let rem = (total_f - elapsed_local).max(0.0);
            self.ad_remaining_secs = rem.ceil() as u32;
            self.ad_progress_pct = ((elapsed_local / total_f) * 100.0).clamp(4.0, 99.0) as u8;
        }
    }

    fn clear_ad_telemetry(&mut self) {
        self.in_ad_break = false;
        self.swap_needs_backup = false;
        self.swap_backup_locked = false;
        self.failed_candidates_this_break.clear();
        self.active_backup_candidate_key = None;
        self.active_backup_is_proxy = false;
        self.active_backup_proxy_host = None;
        self.ad_started_at = None;
        self.ad_times_cache.clear();
        self.current_ad_index = 0;
        self.total_ads_in_break = 0;
        self.ad_total_secs = 0;
        self.ad_remaining_secs = 0;
        self.ad_progress_pct = 0;
        self.ad_start_wall_ms = 0;
        self.ad_end_wall_ms = 0;
        self.ad_roll_type.clear();
    }

    pub fn update_floor(&mut self, media_seq: u64, seg_count: u64, disc_seq: u64, disc_in_pl: u64) {
        if seg_count == 0 {
            return;
        }
        self.continuity_floor.min_media_seq = self.continuity_floor.min_media_seq.max(media_seq);
        self.continuity_floor.min_end_seq = self
            .continuity_floor
            .min_end_seq
            .max(media_seq.saturating_add(seg_count));
        self.continuity_floor.min_disc_seq = self.continuity_floor.min_disc_seq.max(disc_seq);
        self.continuity_floor.min_disc_seq_for_reset = self
            .continuity_floor
            .min_disc_seq_for_reset
            .max(disc_seq.saturating_add(disc_in_pl));
    }

    /// Mode `AdblockMode::Swap` (Exact XtraPlus Android Classic Swap observer):
    /// NEVER mutates `#mainVideo`'s playlist so `#mainVideo` stays locked at 1080p60/1440p60/4K!
    /// Uses exact Android `ExoPlayerService.isAdSegmentMeta` (all 19 KNOWN_AD_BRANDS + open/bounded
    /// DATERANGEs + prefetch segments) and single-shot `checked_first_playlist` (`ExoPlayerService.kt:2845`)
    /// so pre-roll ads exit immediately when live resumes instead of waiting 12-20s!
    pub fn process_swap_observer(
        &mut self,
        primary_url: &str,
        primary_text: &str,
        quality_label: &str,
        low_latency: bool,
    ) -> String {
        self.last_primary_access_at = Instant::now();
        let parsed = parse_media_playlist(primary_url, primary_text);
        let is_initial = !self.checked_first_playlist;
        if parsed.verdict != PlaylistVerdict::Empty {
            self.checked_first_playlist = true;
        }
        let has_ad = classic_swap_playlist_has_ad(primary_url, primary_text, is_initial);
        if !has_ad && parsed.verdict != PlaylistVerdict::Empty {
            self.window.has_seen_content = true;
        }

        if has_ad {
            self.window.note_clean_primary(false);
            if !self.in_ad_break {
                self.in_ad_break = true;
                self.ad_started_at = Some(Instant::now());
                self.ad_times_cache.clear();
                self.shadow_quality_label.clear();
                self.ads_blocked_count = self.ads_blocked_count.saturating_add(1);
                let trigger = describe_ad_trigger(primary_text, &parsed, is_initial);
                xtra_core::diag::info(
                    "SWAP",
                    format!(
                        "[{}] Pub #{} détectée ({trigger} · qual={quality_label}) -> signal backup ON",
                        self.channel, self.ads_blocked_count
                    ),
                );
                tracing::info!(
                    "[{}] Swap: ad break #{} detected ({}), signaling backup player",
                    self.channel,
                    self.ads_blocked_count,
                    trigger
                );
            }
            self.swap_needs_backup = true;
            self.update_ad_pod_telemetry(primary_text, &parsed, is_initial);
        } else {
            if self.in_ad_break {
                self.window.note_clean_primary(true);
                // Keep backup up for 2 clean refreshes to guarantee zero ad tail flash
                if self.window.consecutive_clean_primary < 2 {
                    xtra_core::diag::info(
                        "SWAP",
                        format!(
                            "[{}] Fin de pub en cours ({}/2 refreshes propres · verdict={:?})",
                            self.channel, self.window.consecutive_clean_primary, parsed.verdict
                        ),
                    );
                    self.swap_needs_backup = true;
                    self.update_ad_pod_telemetry(primary_text, &parsed, false);
                } else {
                    let dur_s = self
                        .ad_started_at
                        .map(|t| t.elapsed().as_secs())
                        .unwrap_or(0);
                    xtra_core::diag::info(
                        "SWAP",
                        format!(
                            "[{}] Fin de pub confirmée (2/2 propres · durée={dur_s}s) -> retour sur #mainVideo ({quality_label})",
                            self.channel
                        ),
                    );
                    self.clear_ad_telemetry();
                    self.shadow_quality_label = quality_label.to_string();
                }
            } else {
                self.swap_needs_backup = false;
                self.shadow_quality_label = quality_label.to_string();
            }
        }

        let cleaned = disable_delta_skipping(primary_text);
        if low_latency && !has_ad && !self.in_ad_break && !parsed.has_prefetch_ad() {
            let (promoted, count) = promote_clean_twitch_prefetches(primary_url, &cleaned, &parsed);
            self.prefetch_segments = count.min(u8::MAX as usize) as u8;
            stabilize_media_sequence_urls(primary_url, &promoted)
        } else {
            self.prefetch_segments = 0;
            stabilize_media_sequence_urls(primary_url, &cleaned)
        }
    }
}

/// Spawns XtraPlus Android's exact background pre-warming & continuous refresh loop
/// (4s idle / 1s hot during 90s after any ad, stops automatically if channel is unused for 90s).
pub fn spawn_shadow_prewarm_and_refresh(
    session: Arc<Mutex<ChannelShadowState>>,
    twitch: TwitchClient,
) {
    tokio::spawn(async move {
        let my_gen = {
            let mut st = session.lock().await;
            if st.bg_loop_running && !st.bg_stop_requested {
                return;
            }
            st.bg_generation = st.bg_generation.wrapping_add(1);
            st.bg_stop_requested = false;
            st.bg_loop_running = true;
            st.bg_generation
        };

        loop {
            let (channel, target_meta, target_height, shadow_url, master_age_expired, in_hot, should_stop) = {
                let st = session.lock().await;
                let idle_secs = st.last_primary_access_at.elapsed().as_secs();
                let in_hot = st
                    .last_primary_ad_at
                    .map(|t| t.elapsed().as_millis() < SHADOW_HOT_WINDOW_MS as u128)
                    .unwrap_or(false);
                let master_expired = st
                    .shadow_master_fetched_at
                    .map(|t| t.elapsed().as_millis() >= SHADOW_MASTER_MAX_AGE_MS as u128)
                    .unwrap_or(false);
                (
                    st.channel.clone(),
                    st.primary_variant_meta.clone(),
                    st.target_height,
                    st.shadow_variant_url.clone(),
                    master_expired && !in_hot,
                    in_hot,
                    st.bg_stop_requested || st.bg_generation != my_gen || idle_secs > 90,
                )
            };

            if should_stop {
                let mut st = session.lock().await;
                if st.bg_generation == my_gen {
                    st.bg_loop_running = false;
                    st.invalidate_shadow();
                }
                return;
            }

            if shadow_url.is_none() || master_age_expired {
                let can_warm = {
                    let mut st = session.lock().await;
                    if st.bg_stop_requested || st.bg_generation != my_gen {
                        if st.bg_generation == my_gen {
                            st.bg_loop_running = false;
                        }
                        return;
                    }
                    let backoff_ok = st
                        .warm_backoff_until
                        .map(|t| Instant::now() >= t)
                        .unwrap_or(true);
                    if !st.warm_in_flight && backoff_ok {
                        st.warm_in_flight = true;
                        true
                    } else {
                        false
                    }
                };
                if !can_warm {
                    tokio::time::sleep(Duration::from_millis(1200)).await;
                    continue;
                }
                let t_bg = Instant::now();
                let res =
                    warm_shadow_candidate(&twitch, &channel, target_meta.as_ref(), target_height)
                        .await;
                {
                    let mut st = session.lock().await;
                    st.warm_in_flight = false;
                    if st.bg_stop_requested || st.bg_generation != my_gen {
                        if st.bg_generation == my_gen {
                            st.bg_loop_running = false;
                            st.invalidate_shadow();
                        }
                        return;
                    }
                    if let Some(warmed) = res {
                        xtra_core::diag::info(
                            "ADBLOCK",
                            format!(
                                "[{channel}] Swap+ ombre prête (arrière-plan): {} · {} ({}ms)",
                                warmed.player_type,
                                warmed.chosen.label(),
                                t_bg.elapsed().as_millis()
                            ),
                        );
                        st.consecutive_warm_failures = 0;
                        st.warm_backoff_until = None;
                        st.shadow_master_variants = warmed.master_variants;
                        st.shadow_master_fetched_at = Some(Instant::now());
                        if !(st.in_ad_break && st.is_shadow_fresh()) {
                            st.shadow_source_label = short_player_type(&warmed.player_type);
                            st.shadow_quality_label = warmed.chosen.label();
                            st.shadow_variant_url = Some(warmed.chosen.url.clone());
                            st.shadow_variant_meta = Some(warmed.chosen);
                            st.shadow_player_type = Some(warmed.player_type);
                            st.shadow_parsed = Some(warmed.parsed);
                            st.shadow_fetched_at = Some(Instant::now());
                        }
                    } else {
                        st.consecutive_warm_failures =
                            st.consecutive_warm_failures.saturating_add(1);
                        let wait_ms = shadow_warm_backoff_ms(st.consecutive_warm_failures);
                        st.warm_backoff_until =
                            Some(Instant::now() + Duration::from_millis(wait_ms));
                        drop(st);
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                        continue;
                    }
                }
            } else if let Some(ref url) = shadow_url {
                if let Some(parsed) = fetch_clean_shadow_variant(&twitch, url).await {
                    let mut st = session.lock().await;
                    if st.bg_stop_requested || st.bg_generation != my_gen {
                        if st.bg_generation == my_gen {
                            st.bg_loop_running = false;
                            st.invalidate_shadow();
                        }
                        return;
                    }
                    if st.shadow_variant_url.as_deref() == Some(url.as_str()) {
                        st.shadow_parsed = Some(parsed);
                        st.shadow_fetched_at = Some(Instant::now());
                    }
                } else {
                    let mut st = session.lock().await;
                    if st.bg_stop_requested || st.bg_generation != my_gen {
                        if st.bg_generation == my_gen {
                            st.bg_loop_running = false;
                            st.invalidate_shadow();
                        }
                        return;
                    }
                    if st.shadow_variant_url.as_deref() == Some(url.as_str()) {
                        st.invalidate_shadow();
                    }
                    continue;
                }
            }

            let wait_ms = if in_hot {
                SHADOW_REFRESH_HOT_MS
            } else {
                SHADOW_REFRESH_IDLE_MS
            };
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        }
    });
}

struct WarmedShadow {
    player_type: String,
    master_variants: Vec<MasterVariant>,
    chosen: MasterVariant,
    parsed: ParsedMediaPlaylist,
}

/// Summarizes why a playlist was flagged as containing ads (preroll/midroll, ad segment count,
/// detected brand/title, stitched DATERANGE presence, prefetch ad count) for clear diagnostic logs.
fn describe_ad_trigger(raw_text: &str, parsed: &ParsedMediaPlaylist, is_initial: bool) -> String {
    let roll = if is_initial { "preroll" } else { "midroll" };
    let total_segs = parsed.segments.len();
    let ad_segs = parsed
        .segments
        .iter()
        .filter(|s| s.class == SegmentClass::Ad)
        .count();
    let mut reason_parts: Vec<String> = Vec::new();
    reason_parts.push(format!("type={roll}"));
    reason_parts.push(format!("verdict={:?}", parsed.verdict));
    reason_parts.push(format!("ad_segs={ad_segs}/{total_segs}"));
    if parsed.prefetch_ad_count > 0 {
        reason_parts.push(format!("prefetch_ad={}", parsed.prefetch_ad_count));
    }
    if let Some(first_ad) = parsed.segments.iter().find(|s| s.class == SegmentClass::Ad) {
        let t = first_ad.title.trim();
        if !t.is_empty() && !t.eq_ignore_ascii_case("live") {
            let short: String = t.chars().take(28).collect();
            reason_parts.push(format!("tag={short}"));
        } else if first_ad.uri.to_ascii_lowercase().contains("/stitched/") {
            reason_parts.push("src=stitched".to_string());
        }
    }
    if raw_text.to_ascii_lowercase().contains("twitch-stitched-ad") {
        reason_parts.push("daterange=stitched-ad".to_string());
    }
    reason_parts.join(" · ")
}

/// Exact XtraPlus Android `TvShadowAdblock.warmShadowNow` (`TvShadowAdblock.kt:1837-1928`):
/// Tests `SHADOW_PLAYER_TYPES` STRICTLY SEQUENTIALLY 1-by-1 (no parallel burst!), stopping on the
/// first strictly `CLEAN` source (`verdict == Clean && !has_prefetch_ad()`), with fresh random `X-Device-Id`.
async fn warm_shadow_candidate(
    twitch: &TwitchClient,
    channel: &str,
    target_meta: Option<&MasterVariant>,
    target_height: u32,
) -> Option<WarmedShadow> {
    for &(platform, player_type, use_android) in SHADOW_PLAYER_TYPES {
        let t_cand = Instant::now();
        let attempt: Result<Result<WarmedShadow, String>, _> =
            tokio::time::timeout(Duration::from_millis(SHADOW_REQUEST_TIMEOUT_MS), async {
                let tok = twitch
                    .fetch_stream_playback_token_ex(
                        channel,
                        platform,
                        player_type,
                        use_android,
                        false,
                        None,
                        Some(xtra_twitch::anonymous_backup_device_id()),
                    )
                    .await
                    .map_err(|e| format!("token_err({e})"))?;
                let master_url = TwitchClient::build_usher_live_url(channel, &tok, "avc1", platform)
                    .map_err(|e| format!("usher_url_err({e})"))?;
                let m_resp = twitch
                    .stream_http()
                    .get(&master_url)
                    .send()
                    .await
                    .map_err(|e| format!("master_net({e})"))?;
                if !m_resp.status().is_success() {
                    return Err(format!("master_http={}", m_resp.status().as_u16()));
                }
                let m_text = m_resp.text().await.map_err(|e| format!("master_read({e})"))?;
                let (_, variants) = filter_master_portrait_and_variants(&master_url, &m_text);
                if variants.is_empty() {
                    return Err("no_variants".to_string());
                }
                let chosen = pick_shadow_variant(&variants, target_meta, target_height)
                    .or_else(|| pick_shadow_variant(&variants, None, target_height))
                    .ok_or_else(|| "no_matching_variant".to_string())?;
                let v_resp = twitch
                    .stream_http()
                    .get(&chosen.url)
                    .send()
                    .await
                    .map_err(|e| format!("variant_net({e})"))?;
                if !v_resp.status().is_success() {
                    return Err(format!("variant_http={}", v_resp.status().as_u16()));
                }
                let v_text = v_resp.text().await.map_err(|e| format!("variant_read({e})"))?;
                let parsed = parse_media_playlist(&chosen.url, &v_text);
                // Strict Android `TvShadowAdblock.kt:1899` parity: accept ONLY 100% CLEAN shadow playlists!
                if parsed.verdict == PlaylistVerdict::Clean && !parsed.has_prefetch_ad() {
                    tracing::info!(
                        "[{}] Shadow warmed (seq): {}/{} {} ({}x{}@{:.0}fps, codec={})",
                        channel,
                        platform,
                        player_type,
                        chosen.label(),
                        chosen.width,
                        chosen.height,
                        chosen.frame_rate,
                        chosen.video_codec_family()
                    );
                    Ok(WarmedShadow {
                        player_type: format!("{platform}/{player_type}"),
                        master_variants: variants,
                        chosen,
                        parsed,
                    })
                } else {
                    Err(format!(
                        "rejeté({:?} · pref_ad={} · {})",
                        parsed.verdict,
                        parsed.prefetch_ad_count,
                        chosen.label()
                    ))
                }
            })
            .await;

        match attempt {
            Ok(Ok(warmed)) => return Some(warmed),
            Ok(Err(reason)) => {
                xtra_core::diag::warn(
                    "ADBLOCK",
                    format!(
                        "[{channel}] Swap+ candidat {platform}/{player_type} échec ({}ms): {reason}",
                        t_cand.elapsed().as_millis()
                    ),
                );
            }
            Err(_) => {
                xtra_core::diag::warn(
                    "ADBLOCK",
                    format!(
                        "[{channel}] Swap+ candidat {platform}/{player_type} timeout ({SHADOW_REQUEST_TIMEOUT_MS}ms)",
                    ),
                );
            }
        }
    }
    None
}

async fn fetch_clean_shadow_variant(
    twitch: &TwitchClient,
    variant_url: &str,
) -> Option<ParsedMediaPlaylist> {
    let resp = tokio::time::timeout(
        Duration::from_millis(SHADOW_FAST_REFRESH_TIMEOUT_MS),
        twitch.stream_http().get(variant_url).send(),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let text = resp.text().await.ok()?;
    let parsed = parse_media_playlist(variant_url, &text);
    // Strict Android `TvShadowAdblock.kt:1827, 1979` parity: accept ONLY 100% CLEAN playlists!
    if parsed.verdict == PlaylistVerdict::Clean && !parsed.has_prefetch_ad() {
        Some(parsed)
    } else {
        None
    }
}

/// Exact Rust port of XtraPlus Android 1.4.23 unified Swap backup resolver (`ExoPlayerService.kt` +
/// `TvAdblockBackupPolicy.kt`):
/// - Source-quality direct profiles first (`ps4/site`, `android/site`, `web/frontpage`, `web/site`,
///   `ios/site`, `ps5/site`), then `android/autoplay`, `android/picture-by-picture`, and remaining web
///   profiles — alternating signed-in -> anonymous in place on the 7 core profiles when logged in.
/// - Reachable built-in regional HLS proxies strictly last, using an isolated HTTP connection pool.
/// - Strictly sequential probing (`use_pairs_after_first = false`) with real-time `on_probing` HUD badge
///   callback (`ps4…`, `android…`, `Proxy EU Luminous…`).
/// - Timeouts: 3.0s direct, 5.0s last-resort proxy; 403 channel-only geo-block, 45s transient, 10m hard.
pub async fn resolve_clean_swap_backup_master<F>(
    twitch: &TwitchClient,
    channel: &str,
    probe_ctx: &BackupProbeContext,
    failed_candidates_this_break: &HashSet<String>,
    geo_blocked_proxies: &HashSet<String>,
    max_height: Option<u32>,
    is_midroll: bool,
    on_probing: F,
) -> (Option<ResolvedSwapBackup>, Vec<String>)
where
    F: Fn(Option<&str>) + Send + Sync + 'static,
{
    let codecs_str = if probe_ctx.supported_codecs.trim().is_empty() {
        "av1,h265,h264"
    } else {
        probe_ctx.supported_codecs.as_str()
    };
    let last_resort_proxies = backup_policy::build_last_resort_proxy_candidates(
        channel,
        Some(codecs_str),
        probe_ctx.low_latency,
        &probe_ctx.configured_proxies,
        geo_blocked_proxies,
        |h| probe_ctx.is_proxy_failed(h),
        probe_ctx.time_zone_id.as_deref(),
    );
    let winner = backup_policy::current_winner(BackupEngine::ClassicSwap);
    let include_signed_in =
        probe_ctx.include_signed_in_fallback && twitch.has_any_account_token();
    let candidates: Vec<BackupCandidate> = backup_policy::build_classic_swap_candidates(
        &[],
        &last_resort_proxies,
        winner.as_ref().map(|(k, p)| (k.as_str(), *p)),
        include_signed_in,
        is_midroll,
    )
    .into_iter()
    .filter(|c| !failed_candidates_this_break.contains(&c.key()))
    .collect();

    if candidates.is_empty() {
        on_probing(None);
        return (None, Vec::new());
    }

    let new_geo_blocked = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));

    let ch_owned = channel.to_string();
    let tw_owned = twitch.clone();
    let ctx_owned = probe_ctx.clone();
    let codecs_owned = codecs_str.to_string();
    let geo_out = new_geo_blocked.clone();
    let probe_cb = Arc::new(on_probing);
    let probe_cb_inner = probe_cb.clone();

    let matched = backup_policy::probe_candidates(
        candidates,
        false,
        0,
        move |cand| {
            let tw = tw_owned.clone();
            let ch = ch_owned.clone();
            let ctx = ctx_owned.clone();
            let codecs = codecs_owned.clone();
            let geo_acc = geo_out.clone();
            let cb = probe_cb_inner.clone();
            async move {
                // Exact Android 1.4.23 parity: skip signed-in candidate immediately if we lack an account
                // token for that platform (e.g. web_token without code_token on android/*).
                if !cand.is_proxy
                    && cand.use_auth_token
                    && !tw.has_account_token_for_platform(&cand.platform)
                {
                    return None;
                }

                let probing_lbl = cand.probing_badge_label();
                cb(Some(&probing_lbl));

                let t_try = Instant::now();
                let mode_tag = if cand.is_proxy {
                    if cand.is_user_configured_proxy {
                        "proxy/user"
                    } else {
                        "proxy/fallback"
                    }
                } else if cand.use_auth_token {
                    "okhttp/auth"
                } else {
                    "okhttp/anon"
                };
                let timeout_ms = if cand.is_proxy {
                    SWAP_LAST_RESORT_PROXY_TIMEOUT_MS
                } else {
                    SWAP_DIRECT_TIMEOUT_MS
                };
                let http_client = if cand.is_proxy {
                    &ctx.proxy_http
                } else {
                    tw.stream_http()
                };

                let res: Result<Option<(String, String, MasterVariant, String)>, _> =
                    tokio::time::timeout(Duration::from_millis(timeout_ms), async {
                        let master_url = if cand.is_proxy {
                            cand.player_type.clone()
                        } else {
                            // Dec 2026 TTV-AB v42 + TwitchUnblock-Web parity:
                            // NEVER send `X-Device-Id` on signed-out backup probes (nor on signed-in probes)
                            // so Twitch doesn't link anonymous backup attempts into the same ad-targeted session.
                            let tok = match tw
                                .fetch_stream_playback_token_ex(
                                    &ch,
                                    &cand.platform,
                                    &cand.player_type,
                                    cand.use_android_client(),
                                    cand.use_auth_token,
                                    cand.client_id_override.as_deref(),
                                    None,
                                )
                                .await
                            {
                                Ok(t) => t,
                                Err(e) => {
                                    xtra_core::diag::warn(
                                        "SWAP",
                                        format!(
                                            "[{ch}] Skip [{} · {mode_tag} · {}ms]: token ({e})",
                                            cand.log_label(),
                                            t_try.elapsed().as_millis()
                                        ),
                                    );
                                    return None;
                                }
                            };
                            match TwitchClient::build_usher_backup_live_url(&ch, &tok, &codecs, &cand.platform) {
                                Ok(u) => u,
                                Err(_) => return None,
                            }
                        };

                        let m_resp = match http_client.get(&master_url).send().await {
                            Ok(r) => r,
                            Err(e) => {
                                xtra_core::diag::warn(
                                    "SWAP",
                                    format!(
                                        "[{ch}] Skip [{} · {mode_tag} · {}ms]: master ({e})",
                                        cand.log_label(),
                                        t_try.elapsed().as_millis()
                                    ),
                                );
                                if cand.is_proxy {
                                    if let Some(ref h) = cand.proxy_host {
                                        ctx.mark_proxy_transient_failed(h);
                                    }
                                }
                                return None;
                            }
                        };
                        let m_status = m_resp.status().as_u16();
                        if !m_resp.status().is_success() {
                            xtra_core::diag::warn(
                                "SWAP",
                                format!(
                                    "[{ch}] Skip [{} · {mode_tag} · {}ms]: master HTTP {m_status}",
                                    cand.log_label(),
                                    t_try.elapsed().as_millis()
                                ),
                            );
                            if cand.is_proxy {
                                if let Some(ref h) = cand.proxy_host {
                                    let mut geo = geo_acc.lock();
                                    ctx.record_fallback_proxy_failure(h, m_status, &mut geo);
                                }
                            }
                            return None;
                        }
                        let Ok(m_text) = m_resp.text().await else {
                            if cand.is_proxy {
                                if let Some(ref h) = cand.proxy_host {
                                    ctx.mark_proxy_transient_failed(h);
                                }
                            }
                            return None;
                        };
                        let Some((filtered, best)) =
                            pick_classic_swap_variant(&master_url, &m_text, max_height)
                        else {
                            xtra_core::diag::warn(
                                "SWAP",
                                format!(
                                    "[{ch}] Skip [{} · {mode_tag} · {}ms]: aucune piste vidéo",
                                    cand.log_label(),
                                    t_try.elapsed().as_millis()
                                ),
                            );
                            if cand.is_proxy {
                                if let Some(ref h) = cand.proxy_host {
                                    ctx.mark_proxy_transient_failed(h);
                                }
                            }
                            return None;
                        };

                        let is_direct_media =
                            best.url == master_url && !m_text.contains("#EXT-X-STREAM-INF:");
                        let v_text = if is_direct_media {
                            m_text
                        } else {
                            let v_resp = match http_client.get(&best.url).send().await {
                                Ok(r) => r,
                                Err(e) => {
                                    xtra_core::diag::warn(
                                        "SWAP",
                                        format!(
                                            "[{ch}] Skip [{} · {mode_tag} · {}ms]: media ({e})",
                                            cand.log_label(),
                                            t_try.elapsed().as_millis()
                                        ),
                                    );
                                    if cand.is_proxy {
                                        if let Some(ref h) = cand.proxy_host {
                                            ctx.mark_proxy_transient_failed(h);
                                        }
                                    }
                                    return None;
                                }
                            };
                            let v_status = v_resp.status().as_u16();
                            if !v_resp.status().is_success() {
                                xtra_core::diag::warn(
                                    "SWAP",
                                    format!(
                                        "[{ch}] Skip [{} · {mode_tag} · {}ms]: media HTTP {v_status}",
                                        cand.log_label(),
                                        t_try.elapsed().as_millis()
                                    ),
                                );
                                if cand.is_proxy {
                                    if let Some(ref h) = cand.proxy_host {
                                        let mut geo = geo_acc.lock();
                                        ctx.record_fallback_proxy_failure(h, v_status, &mut geo);
                                    }
                                }
                                return None;
                            }
                            let Ok(t) = v_resp.text().await else {
                                if cand.is_proxy {
                                    if let Some(ref h) = cand.proxy_host {
                                        ctx.mark_proxy_transient_failed(h);
                                    }
                                }
                                return None;
                            };
                            t
                        };

                        if let Some(reject_reason) =
                            inspect_backup_media_playlist_clean_reason(&best.url, &v_text)
                        {
                            xtra_core::diag::warn(
                                "SWAP",
                                format!(
                                    "[{ch}] Skip [{} · {mode_tag} · {} · {}ms]: pub ({reject_reason})",
                                    cand.log_label(),
                                    best.label(),
                                    t_try.elapsed().as_millis(),
                                ),
                            );
                            return None;
                        }

                        xtra_core::diag::info(
                            "SWAP",
                            format!(
                                "[{ch}] Sélectionné [{} · {mode_tag} · {} · {}ms]: backup propre prêt",
                                cand.log_label(),
                                best.label(),
                                t_try.elapsed().as_millis(),
                            ),
                        );
                        let q_lbl = best.label();
                        let source_label = cand.badge_label(if q_lbl == "Source" {
                            None
                        } else {
                            Some(&q_lbl)
                        });
                        Some((master_url, filtered, best, source_label))
                    })
                    .await;

                match res {
                    Ok(val) => val,
                    Err(_) => {
                        if cand.is_proxy {
                            if let Some(ref h) = cand.proxy_host {
                                ctx.mark_proxy_transient_failed(h);
                            }
                        }
                        xtra_core::diag::warn(
                            "SWAP",
                            format!("[{ch}] Skip [{} · {mode_tag}]: timeout ({timeout_ms}ms)", cand.log_label()),
                        );
                        None
                    }
                }
            }
        },
    )
    .await;

    probe_cb(None);
    let geo_list = std::mem::take(&mut *new_geo_blocked.lock());
    if let Some((cand, (master_url, filtered_master, best_variant, source_label))) = matched {
        backup_policy::record_winner(BackupEngine::ClassicSwap, &cand);
        return (
            Some(ResolvedSwapBackup {
                master_url,
                filtered_master,
                best_variant,
                source_label,
                candidate_key: cand.key(),
                is_proxy: cand.is_proxy,
                proxy_host: cand.proxy_host,
            }),
            geo_list,
        );
    }
    (None, geo_list)
}

/// Core Swap+ request handler (exact port of `TvShadowAdblock.interceptPlaylistText` + `processMediaPlaylistDecision`).
pub async fn process_swap_plus_playlist(
    session: &Arc<Mutex<ChannelShadowState>>,
    twitch: &TwitchClient,
    variant_url: &str,
    primary_raw_text: &str,
    primary_meta: Option<&MasterVariant>,
    quality_label: &str,
    low_latency: bool,
) -> String {
    let parsed = parse_media_playlist(variant_url, primary_raw_text);

    // Step 1: check whether we need a fast shadow refresh, quality alignment, or on-demand warm (WITHOUT holding lock across HTTP!)
    let (
        need_fast_refresh_url,
        need_warm,
        is_initial,
        has_ad,
        has_seen_content,
        target_meta,
        target_height,
        channel,
        align_candidate,
    ) = {
        let mut st = session.lock().await;
        st.last_primary_access_at = Instant::now();

        // Exact XtraPlus Android `TvShadowAdblock.maybeAlignShadowVariant` (`TvShadowAdblock.kt:1991-2040`):
        // When user switches resolution/FPS (e.g. 1080p60 -> 720p60) or codec family mismatches,
        // proactively realign `shadow_variant_url` from cached `shadow_master_variants`!
        let mut align_candidate: Option<MasterVariant> = None;
        if let Some(m) = primary_meta {
            let prev_meta = st.primary_variant_meta.clone();
            st.primary_variant_meta = Some(m.clone());
            if m.height > 0 {
                st.target_height = m.height;
            }
            let primary_fam = m.video_codec_family();
            let shadow_fam = st
                .shadow_variant_meta
                .as_ref()
                .map(|s| s.video_codec_family())
                .unwrap_or("");
            let codec_mismatch =
                !primary_fam.is_empty() && !shadow_fam.is_empty() && primary_fam != shadow_fam;
            let res_changed = match prev_meta.as_ref() {
                None => false,
                Some(prev) => {
                    (m.height as i64 - prev.height as i64).abs() > 100
                        || (m.frame_rate - prev.frame_rate).abs() >= 10.0
                }
            };
            let cooldown_ok = st
                .last_quality_align_at
                .map(|t| t.elapsed().as_millis() >= QUALITY_ALIGN_COOLDOWN_MS as u128)
                .unwrap_or(true);
            if (codec_mismatch || res_changed)
                && (codec_mismatch || !(st.in_ad_break && st.is_shadow_fresh()))
                && (codec_mismatch || cooldown_ok)
            {
                st.last_quality_align_at = Some(Instant::now());
                let master_fresh = st
                    .shadow_master_fetched_at
                    .map(|t| t.elapsed().as_millis() < SHADOW_MASTER_MAX_AGE_MS as u128)
                    .unwrap_or(false);
                if master_fresh && !st.shadow_master_variants.is_empty() {
                    if let Some(cand) =
                        pick_shadow_variant(&st.shadow_master_variants, Some(m), m.height)
                    {
                        if st.shadow_variant_url.as_deref() != Some(cand.url.as_str()) {
                            align_candidate = Some(cand);
                        }
                    } else {
                        st.invalidate_shadow();
                    }
                } else if codec_mismatch {
                    st.invalidate_shadow();
                }
            }
        }

        // Exact Android `TvShadowAdblock.kt:2390` single-shot initial playlist check:
        // only scan the entire playlist on the very first playlist fetch so pre-roll fallback never hangs 12-20s!
        let is_initial = !st.checked_first_playlist && !st.window.has_seen_content;
        if parsed.verdict != PlaylistVerdict::Empty {
            st.checked_first_playlist = true;
        }
        let has_ad = if is_initial {
            parsed.verdict == PlaylistVerdict::FullAd
                || parsed.verdict == PlaylistVerdict::PartialAd
                || parsed.has_prefetch_ad()
        } else {
            parsed.has_active_ad_at_live_edge
        };

        let in_shadow_cooldown = !has_ad
            && st
                .window
                .active_source_id
                .as_deref()
                .map(|s| s.starts_with("shadow@"))
                .unwrap_or(false)
            && (st.window.consecutive_clean_primary + 1) < CLEAN_STREAK_TO_RETURN;

        let mut fast_url = None;
        let mut need_warm = false;

        if has_ad || in_shadow_cooldown {
            if has_ad {
                st.last_primary_ad_at = Some(Instant::now());
            }
            let last_content_end_ms = st.window.last_served_end_ms.or_else(|| {
                st.window.last_clean_snapshot.as_ref().and_then(|snap| {
                    let seed = build_clean_snapshot_seed_segments(snap, low_latency);
                    seed.last().and_then(|last| {
                        last.pdt_ms
                            .map(|p| p + (last.duration_sec * 1000.0).round() as i64)
                    })
                })
            });
            let shadow_last_pdt_ms = st
                .shadow_parsed
                .as_ref()
                .and_then(|sp| sp.segments.last())
                .and_then(|s| s.pdt_ms);
            let shadow_lags = match (last_content_end_ms, shadow_last_pdt_ms) {
                (Some(lc), Some(sl)) => sl < lc - 500,
                _ => false,
            };
            let fetched_age_ms = st
                .shadow_fetched_at
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(u64::MAX);
            if let Some(ref su) = st.shadow_variant_url {
                if fetched_age_ms >= SHADOW_STALE_ON_AD_MS || (shadow_lags && fetched_age_ms >= 200)
                {
                    fast_url = Some(su.clone());
                }
            }
            if !st.is_shadow_fresh() && fast_url.is_none() {
                need_warm = true;
            }
        }
        (
            fast_url,
            need_warm,
            is_initial,
            has_ad,
            st.window.has_seen_content,
            st.primary_variant_meta.clone(),
            st.target_height,
            st.channel.clone(),
            align_candidate,
        )
    };

    // Async background shadow quality realignment (exact Android `maybeAlignShadowVariant` parity)
    if let Some(cand) = align_candidate {
        let sess_bg = session.clone();
        let tw_bg = twitch.clone();
        let ch_bg = channel.clone();
        tokio::spawn(async move {
            if let Some(sp) = fetch_clean_shadow_variant(&tw_bg, &cand.url).await {
                let mut st = sess_bg.lock().await;
                if !st.in_ad_break {
                    xtra_core::diag::info(
                        "ADBLOCK",
                        format!("[{ch_bg}] Swap+ ombre réalignée sur {}", cand.label()),
                    );
                    st.shadow_quality_label = cand.label();
                    st.shadow_variant_url = Some(cand.url.clone());
                    st.shadow_variant_meta = Some(cand);
                    st.shadow_parsed = Some(sp);
                    st.shadow_fetched_at = Some(Instant::now());
                }
            }
        });
    }

    // Fast single-GET shadow refresh outside lock
    let mut refreshed_ok = false;
    if let Some(ref su) = need_fast_refresh_url {
        if let Some(sp) = fetch_clean_shadow_variant(twitch, su).await {
            let mut st = session.lock().await;
            st.shadow_parsed = Some(sp);
            st.shadow_fetched_at = Some(Instant::now());
            refreshed_ok = true;
        } else {
            let mut st = session.lock().await;
            st.invalidate_shadow();
        }
    }

    // Exact Android `TvShadowAdblock.kt:2424-2431` bounded wait budget:
    // Spawn sequential warm in background and wait AT MOST `PREROLL_WAIT_MS` (3.0s) or `MIDROLL_WAIT_MS` (2.2s)
    // so an hls.js media playlist poll is NEVER blocked for 8+ seconds!
    if (need_warm || (need_fast_refresh_url.is_some() && !refreshed_ok)) && has_ad {
        let allow_warm = {
            let mut st = session.lock().await;
            if !st.warm_in_flight && !st.swap_backup_locked {
                st.warm_in_flight = true;
                st.warm_backoff_until = None; // `force = true` on active ad, exact Android parity
                true
            } else {
                false
            }
        };
        if allow_warm {
            let sess_w = session.clone();
            let tw_w = twitch.clone();
            let ch_w = channel.clone();
            let tm_w = target_meta.clone();
            let th_w = target_height;
            let (tx_done, rx_done) = tokio::sync::oneshot::channel::<()>();
            tokio::spawn(async move {
                let t_warm = Instant::now();
                let res = warm_shadow_candidate(&tw_w, &ch_w, tm_w.as_ref(), th_w).await;
                let mut st = sess_w.lock().await;
                st.warm_in_flight = false;
                if let Some(warmed) = res {
                    xtra_core::diag::info(
                        "ADBLOCK",
                        format!(
                            "[{ch_w}] Swap+ shadow préchauffé (seq): {} · {} ({}ms)",
                            warmed.player_type,
                            warmed.chosen.label(),
                            t_warm.elapsed().as_millis()
                        ),
                    );
                    st.consecutive_warm_failures = 0;
                    st.warm_backoff_until = None;
                    st.shadow_master_variants = warmed.master_variants;
                    st.shadow_master_fetched_at = Some(Instant::now());
                    st.shadow_source_label = short_player_type(&warmed.player_type);
                    st.shadow_quality_label = warmed.chosen.label();
                    st.shadow_variant_url = Some(warmed.chosen.url.clone());
                    st.shadow_variant_meta = Some(warmed.chosen);
                    st.shadow_player_type = Some(warmed.player_type);
                    st.shadow_parsed = Some(warmed.parsed);
                    st.shadow_fetched_at = Some(Instant::now());
                } else {
                    st.consecutive_warm_failures =
                        st.consecutive_warm_failures.saturating_add(1);
                    let wait_ms = shadow_warm_backoff_ms(st.consecutive_warm_failures);
                    st.warm_backoff_until =
                        Some(Instant::now() + Duration::from_millis(wait_ms));
                    xtra_core::diag::warn(
                        "ADBLOCK",
                        format!(
                            "[{ch_w}] Swap+ aucun shadow propre trouvé pendant la pub ({}ms · backoff {}s)",
                            t_warm.elapsed().as_millis(),
                            wait_ms / 1000
                        ),
                    );
                }
                let _ = tx_done.send(());
            });
            let budget_ms = if !has_seen_content {
                PREROLL_WAIT_MS
            } else {
                MIDROLL_WAIT_MS
            };
            let _ = tokio::time::timeout(Duration::from_millis(budget_ms), rx_done).await;
        }
    }

    // Ensure background pre-warm/refresh loop is always alive
    spawn_shadow_prewarm_and_refresh(session.clone(), twitch.clone());

    // Step 2: Run exact XtraPlus `processMediaPlaylistDecision`
    let mut st = session.lock().await;
    // CRITICAL PREROLL FIX: NEVER wipe a clean active shadow window when hls.js upgrades quality (e.g. 480p -> 1080p60)
    // in the middle of an active ad break! Wiping `st.window` mid-preroll caused empty-window fallback to leak raw ad segments.
    if has_ad && st.in_ad_break && !st.window.is_empty() {
        if st.window.last_variant_url.as_deref() != Some(variant_url) {
            xtra_core::diag::info(
                "ADBLOCK",
                format!(
                    "[{}] Swap+ changement de qualité ignoré pendant la pub (fenêtre shadow préservée · win={} · src={})",
                    st.channel,
                    st.window.len(),
                    st.shadow_source_label
                ),
            );
            st.window.last_variant_url = Some(variant_url.to_string());
        }
    } else {
        let prev_url = st.window.last_variant_url.clone();
        st.window.on_quality_switch(variant_url, &parsed);
        if prev_url.is_some() && prev_url.as_deref() != Some(variant_url) {
            xtra_core::diag::info(
                "ADBLOCK",
                format!(
                    "[{}] Swap+ changement de piste -> {quality_label} (verdict={:?} has_ad={has_ad})",
                    st.channel, parsed.verdict
                ),
            );
        }
    }

    let primary_clean_at_live_edge = !has_ad
        && (parsed.verdict == PlaylistVerdict::Clean || parsed.verdict == PlaylistVerdict::PartialAd);
    let on_shadow = st
        .window
        .active_source_id
        .as_deref()
        .map(|s| s.starts_with("shadow@"))
        .unwrap_or(false);

    let primary_has_map = parsed.active_map_line.is_some()
        || st
            .window
            .last_clean_snapshot
            .as_ref()
            .and_then(|s| s.active_map_line.as_ref())
            .is_some();
    let shadow_has_map = st
        .shadow_parsed
        .as_ref()
        .and_then(|s| s.active_map_line.as_ref())
        .is_some();
    let primary_container = if primary_has_map { "fmp4" } else { "ts" };
    let shadow_container = if shadow_has_map { "fmp4" } else { "ts" };
    let primary_codec = st
        .primary_variant_meta
        .as_ref()
        .map(|m| m.video_codec_family())
        .unwrap_or("");
    let shadow_codec = st
        .shadow_variant_meta
        .as_ref()
        .map(|m| m.video_codec_family())
        .unwrap_or("");
    let container_compatible = st.window.is_empty() || primary_has_map == shadow_has_map;
    let codec_compatible =
        primary_codec.is_empty() || shadow_codec.is_empty() || primary_codec == shadow_codec;

    let shadow_fresh = st.is_shadow_fresh();
    let shadow_is_clean = st
        .shadow_parsed
        .as_ref()
        .map(|sp| sp.verdict == PlaylistVerdict::Clean && !sp.has_prefetch_ad())
        .unwrap_or(false);
    let clean_shadow_available = shadow_fresh
        && shadow_is_clean
        && st.shadow_variant_url.is_some()
        && container_compatible
        && codec_compatible;
    if has_ad && !clean_shadow_available {
        xtra_core::diag::warn(
            "ADBLOCK",
            format!(
                "[{}] Swap+ shadow indisponible sur pub (fresh={shadow_fresh} clean={shadow_is_clean} container_ok={container_compatible} [{primary_container}/{shadow_container}] codec_ok={codec_compatible} [{primary_codec}/{shadow_codec}] verdict={:?})",
                st.channel, parsed.verdict
            ),
        );
    }

    // Once Swap+ handed off to Classic Swap backup for this ad break, STAY on Classic Swap until
    // primary is completely clean for 2 consecutive refreshes — NEVER yank #backupVideo early to
    // expose buffered ad segments on #mainVideo!
    if st.swap_backup_locked {
        let disc_in_pl = parsed.segments.iter().filter(|s| s.has_discontinuity).count() as u64;
        st.update_floor(parsed.media_sequence, parsed.segments.len() as u64, parsed.discontinuity_sequence, disc_in_pl);
        if has_ad {
            st.window.note_clean_primary(false);
            st.in_ad_break = true;
            st.swap_needs_backup = true;
            st.prefetch_segments = 0;
            st.update_ad_pod_telemetry(primary_raw_text, &parsed, is_initial);
            return disable_delta_skipping(primary_raw_text);
        } else {
            st.window.note_clean_primary(true);
            if st.window.consecutive_clean_primary < 2 {
                st.in_ad_break = true;
                st.swap_needs_backup = true;
                st.prefetch_segments = 0;
                st.update_ad_pod_telemetry(primary_raw_text, &parsed, false);
                return disable_delta_skipping(primary_raw_text);
            } else {
                xtra_core::diag::info(
                    "ADBLOCK",
                    format!(
                        "[{}] Fin du secours Swap (2 refreshes propres) -> retour propre sur flux principal ({quality_label})",
                        st.channel
                    ),
                );
                let clean_snap = if parsed.verdict == PlaylistVerdict::Clean {
                    parsed.clone()
                } else {
                    parsed.clean_tail_only()
                };
                if !clean_snap.segments.is_empty() {
                    st.window.record_clean_snapshot(clean_snap);
                }
                st.clear_ad_telemetry();
                st.shadow_quality_label = quality_label.to_string();
                let cleaned = disable_delta_skipping(primary_raw_text);
                if low_latency && !parsed.has_prefetch_ad() {
                    let (promoted, count) =
                        promote_clean_twitch_prefetches(variant_url, &cleaned, &parsed);
                    st.prefetch_segments = count.min(u8::MAX as usize) as u8;
                    st.update_floor(
                        parsed.media_sequence,
                        (parsed.segments.len() + count) as u64,
                        parsed.discontinuity_sequence,
                        disc_in_pl,
                    );
                    return stabilize_media_sequence_urls(variant_url, &promoted);
                }
                st.prefetch_segments = 0;
                return stabilize_media_sequence_urls(variant_url, &cleaned);
            }
        }
    }

    // Pure passthrough before any splice has ever occurred (zero overhead, full Twitch Prefetch intact!)
    if primary_clean_at_live_edge && st.window.splice_count == 0 && !on_shadow && st.window.is_empty()
    {
        st.window.note_hold_pass(false);
        let disc_in_pl = parsed.segments.iter().filter(|s| s.has_discontinuity).count() as u64;
        let clean_snap = if parsed.verdict == PlaylistVerdict::Clean {
            parsed.clone()
        } else {
            parsed.clean_tail_only()
        };
        if !clean_snap.segments.is_empty() {
            st.window.record_clean_snapshot(clean_snap);
        }
        st.clear_ad_telemetry();
        st.shadow_quality_label = quality_label.to_string();
        let cleaned = disable_delta_skipping(primary_raw_text);
        if low_latency && !parsed.has_prefetch_ad() {
            let (promoted, count) = promote_clean_twitch_prefetches(variant_url, &cleaned, &parsed);
            st.prefetch_segments = count.min(u8::MAX as usize) as u8;
            st.update_floor(
                parsed.media_sequence,
                (parsed.segments.len() + count) as u64,
                parsed.discontinuity_sequence,
                disc_in_pl,
            );
            return stabilize_media_sequence_urls(variant_url, &promoted);
        }
        st.prefetch_segments = 0;
        st.update_floor(
            parsed.media_sequence,
            parsed.segments.len() as u64,
            parsed.discontinuity_sequence,
            disc_in_pl,
        );
        return stabilize_media_sequence_urls(variant_url, &cleaned);
    }

    // First mid-roll after clean passthrough: seed ContinuityWindow from lastCleanSnapshot + clean prefetch!
    if has_ad && st.window.is_empty() {
        if let Some(snap) = st.window.last_clean_snapshot.clone() {
            let mut seed = build_clean_snapshot_seed_segments(&snap, low_latency);
            for (i, seg) in seed.iter_mut().enumerate() {
                let sn = snap.media_sequence.saturating_add(i as u64);
                if let Some(stable_uri) = lookup_stabilized_sn_url(variant_url, sn) {
                    seg.uri = stable_uri;
                }
            }
            st.window.ingest(
                "primary",
                &seed,
                snap.media_sequence,
                snap.discontinuity_sequence,
                primary_codec,
                primary_container,
                shadow_codec,
                shadow_container,
            );
        }
        if !st.window.is_empty()
            && (parsed.verdict == PlaylistVerdict::PartialAd
                || parsed.verdict == PlaylistVerdict::Clean)
        {
            st.window.ingest(
                "primary",
                &parsed.segments,
                parsed.media_sequence,
                parsed.discontinuity_sequence,
                primary_codec,
                primary_container,
                shadow_codec,
                shadow_container,
            );
        }
    }

    if primary_clean_at_live_edge {
        st.window.note_clean_primary(true);
    } else if has_ad {
        st.window.note_clean_primary(false);
    }

    let source_used: &str;
    if has_ad && clean_shadow_available {
        source_used = "shadow";
        st.window.note_hold_pass(false);
        let shadow_url = st.shadow_variant_url.clone().unwrap_or_default();
        let shadow_pl = st.shadow_parsed.clone().unwrap();
        let src_id = format!("shadow@{shadow_url}");
        let anchor_to_prev = st.window.is_empty() && st.continuity_floor.min_end_seq > 0;
        let start_seq = if anchor_to_prev {
            st.continuity_floor
                .min_media_seq
                .max(st.continuity_floor.min_end_seq)
        } else {
            shadow_pl.media_sequence
        };
        let start_disc = if anchor_to_prev {
            shadow_pl
                .discontinuity_sequence
                .max(st.continuity_floor.min_disc_seq_for_reset + 1)
        } else {
            shadow_pl.discontinuity_sequence
        };
        st.window.ingest(
            &src_id,
            &shadow_pl.segments,
            start_seq,
            start_disc,
            primary_codec,
            primary_container,
            shadow_codec,
            shadow_container,
        );
    } else if has_ad
        && !clean_shadow_available
        && (on_shadow || (parsed.verdict == PlaylistVerdict::FullAd && !st.window.is_empty()))
    {
        let hold_count = st.window.note_hold_pass(true);
        if hold_count > MAX_HOLD_PASSES {
            xtra_core::diag::warn(
                "ADBLOCK",
                format!(
                    "[{}] Swap+ shadow indisponible après {hold_count} holds -> bascule secours Swap (verrouillé jusqu'à fin pub)",
                    st.channel
                ),
            );
            // Shadow completely unavailable -> hand off cleanly to Classic Swap backup player!
            st.window.reset();
            st.swap_backup_locked = true;
            st.swap_needs_backup = true;
            st.in_ad_break = true;
            st.update_ad_pod_telemetry(primary_raw_text, &parsed, is_initial);
            return disable_delta_skipping(primary_raw_text);
        }
        xtra_core::diag::warn(
            "ADBLOCK",
            format!("[{}] Swap+ hold #{hold_count}/{MAX_HOLD_PASSES} (shadow pas prêt)", st.channel),
        );
        source_used = "hold";
    } else if has_ad
        && !clean_shadow_available
        && (parsed.verdict == PlaylistVerdict::PartialAd || parsed.verdict == PlaylistVerdict::Clean)
    {
        source_used = "primary-partial";
        st.window.note_hold_pass(false);
        st.window.ingest(
            "primary",
            &parsed.segments,
            parsed.media_sequence,
            parsed.discontinuity_sequence,
            primary_codec,
            primary_container,
            shadow_codec,
            shadow_container,
        );
    } else if primary_clean_at_live_edge
        && on_shadow
        && st.window.consecutive_clean_primary < CLEAN_STREAK_TO_RETURN
        && clean_shadow_available
    {
        source_used = "shadow-cooldown";
        st.window.note_hold_pass(false);
        let shadow_url = st.shadow_variant_url.clone().unwrap_or_default();
        let shadow_pl = st.shadow_parsed.clone().unwrap();
        let src_id = format!("shadow@{shadow_url}");
        st.window.ingest(
            &src_id,
            &shadow_pl.segments,
            shadow_pl.media_sequence,
            shadow_pl.discontinuity_sequence,
            primary_codec,
            primary_container,
            shadow_codec,
            shadow_container,
        );
    } else if primary_clean_at_live_edge {
        source_used = "primary";
        st.window.note_hold_pass(false);
        let tail = if parsed.verdict == PlaylistVerdict::Clean {
            parsed.clone()
        } else {
            parsed.clean_tail_only()
        };
        // Exact XtraPlus Android TvShadowAdblock parity: once ContinuityWindow is active
        // (after the first ad splice), work strictly with finalized 2s segments and NEVER
        // re-promote raw Twitch prefetches so unlabeled mid-roll prefetches can never leak!
        st.prefetch_segments = 0;
        st.window.ingest(
            "primary",
            &tail.segments,
            tail.media_sequence,
            tail.discontinuity_sequence,
            primary_codec,
            primary_container,
            shadow_codec,
            shadow_container,
        );
    } else {
        source_used = "fallback";
        st.window.note_hold_pass(false);
    }

    let ad_badge_active = matches!(
        source_used,
        "shadow" | "shadow-cooldown" | "shadow-fallback" | "hold"
    ) || (has_ad && source_used != "fallback");
    if source_used != "primary" {
        st.prefetch_segments = 0;
    }

    if ad_badge_active {
        if !st.in_ad_break {
            st.in_ad_break = true;
            st.ad_started_at = Some(Instant::now());
            st.ad_times_cache.clear();
            st.ads_blocked_count = st.ads_blocked_count.saturating_add(1);
            let trigger = describe_ad_trigger(primary_raw_text, &parsed, is_initial);
            xtra_core::diag::info(
                "ADBLOCK",
                format!(
                    "[{}] Swap+ pub #{} interceptée · mode={source_used} · shadow={} ({}) · {trigger}",
                    st.channel,
                    st.ads_blocked_count,
                    st.shadow_source_label,
                    st.shadow_quality_label,
                ),
            );
        }
        st.swap_needs_backup = false;
        st.update_ad_pod_telemetry(primary_raw_text, &parsed, is_initial);
    } else if has_ad && source_used == "fallback" {
        // Empty preroll where no shadow could warm: trigger Classic Swap backup player!
        if !st.in_ad_break {
            st.in_ad_break = true;
            st.ad_started_at = Some(Instant::now());
            st.ad_times_cache.clear();
            st.ads_blocked_count = st.ads_blocked_count.saturating_add(1);
            let trigger = describe_ad_trigger(primary_raw_text, &parsed, is_initial);
            xtra_core::diag::warn(
                "ADBLOCK",
                format!(
                    "[{}] Swap+ fallback vers Swap backup (shadow non prêt · {trigger})",
                    st.channel
                ),
            );
        }
        st.swap_backup_locked = true;
        st.swap_needs_backup = true;
        st.update_ad_pod_telemetry(primary_raw_text, &parsed, is_initial);
    } else {
        if st.in_ad_break {
            let dur_s = st.ad_started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
            xtra_core::diag::info(
                "ADBLOCK",
                format!(
                    "[{}] Swap+ retour propre sur flux principal ({quality_label} · durée={dur_s}s · splices={})",
                    st.channel, st.window.splice_count
                ),
            );
        }
        st.clear_ad_telemetry();
        st.shadow_quality_label = quality_label.to_string();
    }

    if !st.window.is_empty() {
        let floor = st.continuity_floor;
        st.window.enforce_continuity_floor(floor);
        let emitted = st
            .window
            .emit(&parsed.header_lines, parsed.active_map_line.as_deref());
        let ms = st.window.media_sequence.unwrap_or(0);
        let wl = st.window.len() as u64;
        let ds = st.window.discontinuity_sequence;
        let dc = st.window.discontinuity_count() as u64;
        st.update_floor(ms, wl, ds, dc);
        return emitted;
    }

    // Empty window fallback: never return an empty playlist
    if has_ad {
        xtra_core::diag::warn(
            "ADBLOCK",
            format!(
                "[{}] Swap+ ATTENTION fallback fenêtre vide (verdict={:?} segs={} swap_backup={})",
                st.channel,
                parsed.verdict,
                parsed.segments.len(),
                st.swap_needs_backup
            ),
        );
    }
    let disc_in_pl = parsed.segments.iter().filter(|s| s.has_discontinuity).count() as u64;
    st.update_floor(
        parsed.media_sequence,
        parsed.segments.len() as u64,
        parsed.discontinuity_sequence,
        disc_in_pl,
    );
    disable_delta_skipping(primary_raw_text)
}

fn short_player_type(pt: &str) -> String {
    pt.rsplit('/').next().unwrap_or(pt).to_string()
}

pub fn should_use_swap_observer(mode: AdblockMode) -> bool {
    matches!(mode, AdblockMode::Swap | AdblockMode::Vod | AdblockMode::Proxy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_anchored_splice_is_seamless_and_monotonic() {
        let mut win = ContinuityWindow::new();
        let make_seg = |host: &str, id: u32, pdt_ms: i64| HlsSegment {
            uri: format!("https://{host}.hls.ttvnw.net/v1/segment/SEG_{id}.ts"),
            duration_sec: 2.0,
            title: "live".into(),
            pdt_iso: Some(format_iso_ms(pdt_ms)),
            pdt_ms: Some(pdt_ms),
            map_line: None,
            key_line: None,
            byte_range_line: None,
            has_discontinuity: false,
            class: SegmentClass::Content,
        };

        let primary_segs: Vec<HlsSegment> = (1..=6)
            .map(|i| make_seg("edge-a", i, 1_700_000_000_000 + (i as i64) * 2000))
            .collect();
        win.ingest("primary", &primary_segs, 100, 0, "avc1", "ts", "avc1", "ts");
        assert_eq!(win.window.len(), 6);
        assert_eq!(win.media_sequence, Some(100));

        // Shadow on a DIFFERENT CDN host (`edge-b`) shares segment 6 and adds 7, 8!
        let shadow_segs: Vec<HlsSegment> = (4..=8)
            .map(|i| make_seg("edge-b", i, 1_700_000_005_000 + (i as i64) * 2000))
            .collect();
        let added = win.ingest(
            "shadow@frontpage",
            &shadow_segs,
            200,
            0,
            "avc1",
            "ts",
            "avc1",
            "ts",
        );
        assert_eq!(added, 2); // ONLY segments 7 & 8 — zero duplicates!
        assert_eq!(win.window.len(), 8);
        let rendered = win.emit(&["#EXTM3U".into(), "#EXT-X-TARGETDURATION:2".into()], None);
        // Seamless URI-anchored splice on matching codec/container must NOT emit EXT-X-DISCONTINUITY!
        assert!(!rendered.contains("#EXT-X-DISCONTINUITY\n"));
        assert!(rendered.contains("SEG_7.ts"));
        assert!(rendered.contains("SEG_8.ts"));
    }

    #[test]
    fn clean_snapshot_seed_includes_clean_prefetches_for_continuous_splice() {
        let raw = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:500\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_500.ts\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_501.ts\n\
#EXT-X-TWITCH-PREFETCH:https://edge-a.hls.ttvnw.net/v1/segment/SEG_502.ts\n\
#EXT-X-TWITCH-PREFETCH:https://edge-a.hls.ttvnw.net/v1/segment/SEG_503.ts\n";
        let snap = parse_media_playlist("https://edge-a.hls.ttvnw.net/1080p60.m3u8", raw);
        let seeded_ll = build_clean_snapshot_seed_segments(&snap, true);
        assert_eq!(seeded_ll.len(), 4);
        assert!(seeded_ll[2].uri.ends_with("SEG_502.ts"));
        assert!(seeded_ll[3].uri.ends_with("SEG_503.ts"));
        assert_eq!(seeded_ll[2].pdt_ms, Some(seeded_ll[1].pdt_ms.unwrap() + 2000));
        assert_eq!(seeded_ll[3].pdt_ms, Some(seeded_ll[2].pdt_ms.unwrap() + 2000));

        let seeded_norm = build_clean_snapshot_seed_segments(&snap, false);
        assert_eq!(seeded_norm.len(), 2);

        // CMAF fMP4 (1440p60 HEVC/AV1) also seeds up to 2 clean prefetches in low-latency mode (matching hls.js >= 1.7.5)
        let raw_fmp4 = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:500\n\
#EXT-X-MAP:URI=\"https://edge-a.hls.ttvnw.net/v1/segment/init.mp4\"\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_500.m4s\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_501.m4s\n\
#EXT-X-TWITCH-PREFETCH:https://edge-a.hls.ttvnw.net/v1/segment/SEG_502.m4s\n\
#EXT-X-TWITCH-PREFETCH:https://edge-a.hls.ttvnw.net/v1/segment/SEG_503.m4s\n";
        let snap_fmp4 = parse_media_playlist("https://edge-a.hls.ttvnw.net/1440p60.m3u8", raw_fmp4);
        let seeded_fmp4 = build_clean_snapshot_seed_segments(&snap_fmp4, true);
        assert_eq!(seeded_fmp4.len(), 4);
    }

    #[test]
    fn classic_swap_observer_catches_19_brands_open_daterange_and_exits_preroll_immediately() {
        let mut st = ChannelShadowState::new("testch");
        let url = "https://edge-a.hls.ttvnw.net/1080p60.m3u8";

        // 1) Initial playlist (`checked_first_playlist == false`) with a non-Amazon brand from
        //    Android's 19 KNOWN_AD_BRANDS (`DoubleClick|999`) AND an open stitched-ad DATERANGE.
        let preroll_pl = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:10\n\
#EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\",START-DATE=\"2026-12-10T12:00:00.000Z\"\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,DoubleClick|999\n\
https://edge-a.hls.ttvnw.net/v1/segment/AD_10.ts\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:02.000Z\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_11.ts\n";
        st.process_swap_observer(url, preroll_pl, "1080p60", true);
        assert!(st.checked_first_playlist);
        assert!(st.in_ad_break);
        assert!(st.swap_needs_backup);
        assert_eq!(st.ads_blocked_count, 1);

        // 2) Subsequent playlists (`checked_first_playlist == true` -> single-shot!):
        //    Old historical ad segment is STILL at the top of the sliding window, while live edge is clean.
        //    Must NOT stay stuck in ad break for 12-20s waiting for AD_10 to age out!
        let recovering_pl = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:10\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,DoubleClick|999\n\
https://edge-a.hls.ttvnw.net/v1/segment/AD_10.ts\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:02.000Z\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_11.ts\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:04.000Z\n\
#EXTINF:2.000,live\n\
https://edge-a.hls.ttvnw.net/v1/segment/SEG_12.ts\n";
        st.process_swap_observer(url, recovering_pl, "1080p60", true);
        assert_eq!(st.window.consecutive_clean_primary, 1);
        assert!(st.swap_needs_backup); // holds 1 more refresh for zero ad tail flash

        st.process_swap_observer(url, recovering_pl, "1080p60", true);
        assert!(!st.in_ad_break);
        assert!(!st.swap_needs_backup);
    }

    #[test]
    fn fallback_proxy_failure_classification_and_cooldowns_match_android_1422() {
        let ctx = BackupProbeContext::default();
        let t0 = Instant::now();
        let mut geo = Vec::new();

        // 1) HTTP 403 -> channel-only geo-block (NOT globally failed)
        ctx.record_fallback_proxy_failure_at("eu.luminous.dev", 403, &mut geo, t0);
        assert_eq!(geo, vec!["eu.luminous.dev".to_string()]);
        assert!(!ctx.is_proxy_failed_at("eu.luminous.dev", t0));

        // 2) Timeout / 429 / 502 / 503 / 504 -> 45s transient cooldown (recovers after 45s)
        for status in [0u16, 429, 502, 503, 504] {
            let host = format!("transient-{status}.example");
            ctx.record_fallback_proxy_failure_at(&host, status, &mut geo, t0);
            assert!(ctx.is_proxy_failed_at(&host, t0 + Duration::from_secs(44)));
            assert!(!ctx.is_proxy_failed_at(&host, t0 + Duration::from_secs(46)));
        }

        // 3) Hard HTTP error (e.g. 500) -> 10-minute cooldown, never shortened by later transient failure
        ctx.record_fallback_proxy_failure_at("hard.example", 500, &mut geo, t0);
        ctx.mark_proxy_transient_failed_at("hard.example", t0 + Duration::from_secs(1));
        assert!(ctx.is_proxy_failed_at("hard.example", t0 + Duration::from_secs(300)));
        assert!(!ctx.is_proxy_failed_at("hard.example", t0 + Duration::from_secs(601)));
    }

    #[test]
    fn continuity_window_clears_pdt_cache_on_source_switch_without_rejecting_primary_return() {
        let mut win = ContinuityWindow::new();
        let make_seg = |host: &str, name: &str, pdt_ms: i64| HlsSegment {
            uri: format!("https://{host}.hls.ttvnw.net/v1/segment/{name}.ts"),
            duration_sec: 2.0,
            title: "live".into(),
            pdt_iso: Some(format_iso_ms(pdt_ms)),
            pdt_ms: Some(pdt_ms),
            map_line: None,
            key_line: None,
            byte_range_line: None,
            has_discontinuity: false,
            class: SegmentClass::Content,
        };

        let base = 1_700_000_000_000i64;
        let primary_init: Vec<HlsSegment> = (1..=5)
            .map(|i| make_seg("edge-a", &format!("PRIM_{i}"), base + (i as i64) * 2000))
            .collect();
        win.ingest("primary", &primary_init, 100, 0, "avc1", "ts", "avc1", "ts");
        assert_eq!(win.window.len(), 5);

        // Shadow CDN has PDT skewed +7000ms ahead of primary (`21s, 23s, 25s` -> prev_last_end_ms = 27s)!
        let shadow_segs = vec![
            make_seg("edge-b", "SHAD_1", base + 21_000),
            make_seg("edge-b", "SHAD_2", base + 23_000),
            make_seg("edge-b", "SHAD_3", base + 25_000),
        ];
        let added_shadow = win.ingest("shadow@frontpage", &shadow_segs, 200, 0, "avc1", "ts", "avc1", "ts");
        assert_eq!(added_shadow, 3);

        // 1) Ad ends -> return to primary whose PDT clock is 18s / 20s (> 4s behind shadow's 27s end).
        //    Exact Android TvShadowAdblock.kt:936-981 parity:
        //    - Anti-stall guard re-anchors to PRIM_6 / PRIM_7
        //    - Clears old shadow `seen_pdt_ms` / `seen_set` while keeping `seen_uri_set` intact
        //    - Updates `last_served_end_ms` to 22s (NO cross-source `max_served_pdt_ms` stuck at 27s!)
        let primary_return = vec![
            make_seg("edge-a", "PRIM_6", base + 18_000),
            make_seg("edge-a", "PRIM_7", base + 20_000),
        ];
        // Boundary-overlap minimizer picks PRIM_7 (closest to shadow's 27s end) and resets last_served_end_ms to 22s.
        let added_return = win.ingest("primary", &primary_return, 110, 0, "avc1", "ts", "avc1", "ts");
        assert_eq!(added_return, 1);

        // 2) Next primary poll 2s later (`source_changed == false`):
        //    PRIM_8 (22s) and PRIM_9 (24s) overlap shadow's old 21s/23s/25s PDTs and are < shadow's 27s end!
        //    Without P4 (clearing `seen_pdt_ms` & removing `max_served_pdt_ms`), BOTH would be dropped -> stall!
        //    Also include an already-seen URI (`PRIM_7`) to verify `seen_uri_set` was preserved.
        let primary_next = vec![
            make_seg("edge-a", "PRIM_7", base + 20_000),
            make_seg("edge-a", "PRIM_8", base + 22_000),
            make_seg("edge-a", "PRIM_9", base + 24_000),
        ];
        let added_next = win.ingest("primary", &primary_next, 111, 0, "avc1", "ts", "avc1", "ts");
        assert_eq!(added_next, 2);

        let rendered = win.emit(&["#EXTM3U".into(), "#EXT-X-TARGETDURATION:2".into()], None);
        assert!(rendered.contains("PRIM_7.ts"));
        assert!(rendered.contains("PRIM_8.ts"));
        assert!(rendered.contains("PRIM_9.ts"));
    }
}
