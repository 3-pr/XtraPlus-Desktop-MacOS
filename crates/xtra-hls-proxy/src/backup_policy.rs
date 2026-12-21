use once_cell::sync::Lazy;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use xtra_core::HlsProxyEntry;

/// Exact Rust port of XtraPlus Android 1.4.23 `TvAdblockBackupPolicy` + `TvProxyStatus` prewarm:
/// - Unified Classic Swap backup engine with 16 direct profiles, Source-quality first:
///   `ps4/site`, `android/site`, `web/frontpage`, `web/site`, `ios/site`, `ps5/site`,
///   `android/autoplay [kd1unb]`, `android/autoplay [ue6666]`, `android/picture-by-picture`,
///   and the remaining 7 web fallback player types.
/// - When signed in (`include_signed_in_fallback = true`), the 7 core direct profiles alternate
///   **signed-in -> anonymous** in place so clean full-quality tokens are discovered in <1 s.
/// - Reachable built-in regional HLS proxies (`EU / NA / SA / AS` + provider diversity) sit
///   strictly at the end as last-resort fallback (user-configured ads-only proxies stay first).
/// - Background `/ping` reachability pre-warming (`PREWARM_INTERVAL_MS = 10 min`, `3 s` timeout)
///   filters out dead fallback proxies before a mid-roll arrives.
/// - 15-minute session winner memory that never bans direct players (direct winner -> #1; proxy
///   winner -> keeps #1 direct first and puts winning proxy #2 for <1 s fallback).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackupEngine {
    ClassicSwap,
}

pub const PROXY_PLATFORM: &str = "xtra_custom_proxy";
pub const WINNER_TTL_MS: u64 = 15 * 60 * 1000;
pub const PAIR_PRIORITY_GRACE_MS: u64 = 250;
pub const PREWARM_INTERVAL_MS: u64 = 10 * 60 * 1000;
pub const REACHABLE_TIMEOUT_MS: u64 = 3_000;

/// Built-in public HLS proxy templates (exact Android 1.4.22 `DEFAULT_LAST_RESORT_HLS_PROXIES` parity),
/// used only as last-resort fallback when top direct players carry ads or fail.
pub const DEFAULT_LAST_RESORT_HLS_PROXIES: &[&str] = &[
    "eu.luminous.dev/live/$channel",
    "twitch-al.nadeko.net/live/$channel",
    "lb-eu.cdn-perfprod.com/live/$channel",
    "lb-na.cdn-perfprod.com/live/$channel",
    "eu2.luminous.dev/live/$channel",
    "lb-eu2.cdn-perfprod.com/live/$channel",
    "eu3.luminous.dev/live/$channel",
    "lb-eu3.cdn-perfprod.com/live/$channel",
    "lb-eu4.cdn-perfprod.com/live/$channel",
    "lb-eu5.cdn-perfprod.com/live/$channel",
    "as.luminous.dev/live/$channel",
    "lb-sa.cdn-perfprod.com/live/$channel",
    "lb-as.cdn-perfprod.com/live/$channel",
];

const BUILTIN_REGIONAL_FALLBACK_HOSTS: &[&str] = &[
    "lb-na.cdn-perfprod.com",
    "lb-sa.cdn-perfprod.com",
    "lb-as.cdn-perfprod.com",
    "as.luminous.dev",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyRegion {
    Eu,
    Na,
    Sa,
    As,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupCandidate {
    pub platform: String,
    pub player_type: String,
    pub client_id_override: Option<String>,
    pub is_proxy: bool,
    pub is_user_configured_proxy: bool,
    pub proxy_host: Option<String>,
    pub proxy_name: Option<String>,
    pub use_auth_token: bool,
}

impl BackupCandidate {
    pub fn direct(platform: &str, player_type: &str) -> Self {
        Self {
            platform: platform.to_string(),
            player_type: player_type.to_string(),
            client_id_override: None,
            is_proxy: false,
            is_user_configured_proxy: false,
            proxy_host: None,
            proxy_name: None,
            use_auth_token: false,
        }
    }

    pub fn direct_with_cid(platform: &str, player_type: &str, client_id: &str) -> Self {
        Self {
            platform: platform.to_string(),
            player_type: player_type.to_string(),
            client_id_override: Some(client_id.to_string()),
            is_proxy: false,
            is_user_configured_proxy: false,
            proxy_host: None,
            proxy_name: None,
            use_auth_token: false,
        }
    }

    pub fn with_auth_token(&self, use_auth_token: bool) -> Self {
        let mut copy = self.clone();
        copy.use_auth_token = use_auth_token;
        copy
    }

    pub fn proxy(
        expanded_url: String,
        host: String,
        display_name: Option<String>,
        is_user_configured: bool,
    ) -> Self {
        Self {
            platform: PROXY_PLATFORM.to_string(),
            player_type: expanded_url,
            client_id_override: None,
            is_proxy: true,
            is_user_configured_proxy: is_user_configured,
            proxy_host: Some(host),
            proxy_name: display_name,
            use_auth_token: false,
        }
    }

    pub fn cid_tag(&self) -> Option<&'static str> {
        match self.client_id_override.as_deref() {
            Some(c) if c == xtra_twitch::ANDROID_CLIENT_ID => Some("kd1unb"),
            Some(c) if c == xtra_twitch::DEVICE_AUTH_CLIENT_ID => Some("ue6666"),
            Some(c) if c == xtra_twitch::WEB_CLIENT_ID => Some("kimne"),
            _ => None,
        }
    }

    pub fn use_android_client(&self) -> bool {
        !xtra_twitch::uses_web_client_id_for_platform(&self.platform)
    }

    pub fn key(&self) -> String {
        if self.is_proxy {
            let h = self
                .proxy_host
                .clone()
                .or_else(|| extract_host(&self.player_type))
                .unwrap_or_else(|| self.player_type.clone());
            format!("proxy:{}", h.to_ascii_lowercase())
        } else {
            let auth_suffix = if self.use_auth_token { ":auth" } else { "" };
            format!(
                "{}/{}:{}{auth_suffix}",
                self.platform,
                self.player_type,
                self.client_id_override.as_deref().unwrap_or("default")
            )
        }
    }

    pub fn log_label(&self) -> String {
        if self.is_proxy {
            let h = self
                .proxy_host
                .as_deref()
                .map(|s| s.to_string())
                .or_else(|| extract_host(&self.player_type))
                .unwrap_or_else(|| "hls".to_string());
            format!("proxy:{h}")
        } else if let Some(tag) = self.cid_tag() {
            format!("{}/{}[{tag}]", self.platform, self.player_type)
        } else {
            format!("{}/{}", self.platform, self.player_type)
        }
    }

    pub fn source_display_name(&self) -> String {
        if self.is_proxy {
            let label = self
                .proxy_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    self.proxy_host
                        .as_deref()
                        .map(|s| s.to_string())
                        .or_else(|| extract_host(&self.player_type))
                        .map(|h| display_proxy_host(&h))
                });
            return match label {
                Some(l) if l.to_ascii_lowercase().starts_with("proxy ") => l,
                Some(l) => format!("Proxy {l}"),
                None => "Proxy".to_string(),
            };
        }
        format_direct_source_name(&self.platform, &self.player_type)
    }

    pub fn badge_label(&self, quality_label: Option<&str>) -> String {
        let base = self.source_display_name();
        match quality_label.map(str::trim).filter(|s| !s.is_empty()) {
            Some(q) => format!("{base} · {q}"),
            None => base,
        }
    }

    /// Live probing label shown in the adblock HUD badge while this candidate is actively tested
    /// (exact Android 1.4.23 parity: `ps4…`, `android…`, `android pbp…`, `Proxy EU Luminous…`).
    pub fn probing_badge_label(&self) -> String {
        format!("{}…", self.badge_label(None))
    }
}

pub fn format_direct_source_name(platform: &str, player_type: &str) -> String {
    if platform.eq_ignore_ascii_case("ios") && player_type.eq_ignore_ascii_case("site") {
        return "ios".to_string();
    }
    if platform.eq_ignore_ascii_case("ps4") && player_type.eq_ignore_ascii_case("site") {
        return "ps4".to_string();
    }
    if platform.eq_ignore_ascii_case("ps5") && player_type.eq_ignore_ascii_case("site") {
        return "ps5".to_string();
    }
    if platform.eq_ignore_ascii_case("android") && player_type.eq_ignore_ascii_case("site") {
        return "android".to_string();
    }
    if platform.eq_ignore_ascii_case("android")
        && player_type.eq_ignore_ascii_case("picture-by-picture")
    {
        return "android pbp".to_string();
    }
    if platform.eq_ignore_ascii_case("android")
        && player_type.eq_ignore_ascii_case("mobile_feed")
    {
        return "mobile feed".to_string();
    }
    let tail = player_type.rsplit('/').next().unwrap_or(player_type).trim();
    if tail.is_empty() {
        "backup".to_string()
    } else {
        tail.to_string()
    }
}

pub fn display_proxy_host(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    let h = h.strip_prefix("www.").unwrap_or(&h);
    match h {
        "eu.luminous.dev" => "EU Luminous".to_string(),
        "eu2.luminous.dev" => "EU2 Luminous".to_string(),
        "eu3.luminous.dev" => "EU3 Luminous".to_string(),
        "as.luminous.dev" => "AS Luminous".to_string(),
        "twitch-al.nadeko.net" => "Nadeko".to_string(),
        "lb-eu.cdn-perfprod.com" => "PerfProd EU".to_string(),
        "lb-eu2.cdn-perfprod.com" => "PerfProd EU 2".to_string(),
        "lb-eu3.cdn-perfprod.com" => "PerfProd EU 3".to_string(),
        "lb-eu4.cdn-perfprod.com" => "PerfProd EU 4".to_string(),
        "lb-eu5.cdn-perfprod.com" => "PerfProd EU 5".to_string(),
        "lb-na.cdn-perfprod.com" => "PerfProd NA".to_string(),
        "lb-sa.cdn-perfprod.com" => "PerfProd SA".to_string(),
        "lb-as.cdn-perfprod.com" => "PerfProd AS".to_string(),
        other => other.to_string(),
    }
}

/// Shortlisted Classic Swap direct candidates (exact XtraPlus Android 1.4.27 parity, 7 items):
/// - `ps4/site` (preroll-only: skipped automatically on midrolls via `is_midroll = true`)
/// - `web/site` (Source — #1 in TTV-AB & VAFT)
/// - `ios/site` (Source — distinct iOS platform)
/// - `android/site` (Source — Android Mobile Client-ID)
/// - `android/mobile_feed` (Source — Dec 2026 discovery profile)
/// - `web/frontpage` (Source — second distinct Web profile)
/// - `android/autoplay` (low/mid-quality safety net when all Source profiles carry ads)
pub fn classic_swap_default_direct_candidates() -> Vec<BackupCandidate> {
    vec![
        BackupCandidate::direct("ps4", "site"),
        BackupCandidate::direct("web", "site"),
        BackupCandidate::direct("ios", "site"),
        BackupCandidate::direct_with_cid("android", "site", xtra_twitch::ANDROID_CLIENT_ID),
        BackupCandidate::direct_with_cid("android", "mobile_feed", xtra_twitch::ANDROID_CLIENT_ID),
        BackupCandidate::direct("web", "frontpage"),
        BackupCandidate::direct_with_cid("android", "autoplay", xtra_twitch::ANDROID_CLIENT_ID),
    ]
}

/// Direct candidates tried only on opening prerolls (skipped automatically when `is_midroll = true`).
pub fn classic_swap_preroll_only_keys() -> HashSet<String> {
    [BackupCandidate::direct("ps4", "site").key()]
        .into_iter()
        .collect()
}

/// Connected non-Web Source profiles tried first on signed-in ad breaks (Android 1.4.27 parity:
/// non-Web signed-in profiles beat midrolls ~96% of the time, whereas Web signed-in profiles inherit the account's ad break).
pub fn classic_swap_signed_in_source_candidates() -> Vec<BackupCandidate> {
    vec![
        BackupCandidate::direct_with_cid("android", "site", xtra_twitch::ANDROID_CLIENT_ID)
            .with_auth_token(true),
        BackupCandidate::direct("ios", "site").with_auth_token(true),
        BackupCandidate::direct_with_cid("android", "mobile_feed", xtra_twitch::ANDROID_CLIENT_ID)
            .with_auth_token(true),
    ]
}

fn classic_swap_signed_in_autoplay_candidate() -> BackupCandidate {
    BackupCandidate::direct_with_cid("android", "autoplay", xtra_twitch::ANDROID_CLIENT_ID)
        .with_auth_token(true)
}

static LAST_PREWARM_AT: Lazy<Mutex<HashMap<String, u64>>> =
    Lazy::new(|| Mutex::new(HashMap::with_capacity(16)));

/// Exact Android 1.4.23 `TvProxyStatus.shouldPrewarmHost` parity:
/// Returns `true` at most once per `PREWARM_INTERVAL_MS` (10 min) for a normalized host that is
/// not currently marked failed, claiming the slot so rapid channel zapping never spams `/ping`.
pub fn should_prewarm_host(host: &str, is_failed: bool) -> bool {
    should_prewarm_host_at(host, is_failed, now_epoch_ms())
}

pub fn should_prewarm_host_at(host: &str, is_failed: bool, now_ms: u64) -> bool {
    let normalized = host.trim().to_ascii_lowercase();
    if normalized.is_empty() || is_failed {
        return false;
    }
    let mut map = LAST_PREWARM_AT.lock();
    if let Some(&prev) = map.get(&normalized) {
        if now_ms.saturating_sub(prev) < PREWARM_INTERVAL_MS {
            return false;
        }
    }
    map.insert(normalized, now_ms);
    true
}

#[cfg(test)]
pub fn clear_prewarm_for_test() {
    LAST_PREWARM_AT.lock().clear();
}

/// Compact direct-only anonymous candidates for live hover previews (5 items).
pub fn preview_anonymous_candidates() -> Vec<BackupCandidate> {
    vec![
        BackupCandidate::direct_with_cid("android", "autoplay", xtra_twitch::ANDROID_CLIENT_ID),
        BackupCandidate::direct("web", "frontpage"),
        BackupCandidate::direct("web", "site"),
        BackupCandidate::direct("ios", "site"),
        BackupCandidate::direct("ps5", "site"),
    ]
}

#[derive(Debug, Clone)]
struct WinnerEntry {
    key: String,
    is_proxy: bool,
    recorded_at_ms: u64,
}

static WINNERS: Lazy<Mutex<HashMap<BackupEngine, WinnerEntry>>> =
    Lazy::new(|| Mutex::new(HashMap::with_capacity(2)));

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn record_winner(engine: BackupEngine, candidate: &BackupCandidate) {
    record_winner_at(engine, candidate, now_epoch_ms());
}

pub fn record_winner_at(engine: BackupEngine, candidate: &BackupCandidate, now_ms: u64) {
    let mut map = WINNERS.lock();
    map.insert(
        engine,
        WinnerEntry {
            key: candidate.key(),
            is_proxy: candidate.is_proxy,
            recorded_at_ms: now_ms,
        },
    );
}

pub fn current_winner(engine: BackupEngine) -> Option<(String, bool)> {
    current_winner_at(engine, now_epoch_ms())
}

pub fn current_winner_at(engine: BackupEngine, now_ms: u64) -> Option<(String, bool)> {
    let mut map = WINNERS.lock();
    let entry = map.get(&engine)?;
    if now_ms.saturating_sub(entry.recorded_at_ms) > WINNER_TTL_MS {
        map.remove(&engine);
        None
    } else {
        Some((entry.key.clone(), entry.is_proxy))
    }
}

#[cfg(test)]
pub fn clear_winners_for_test() {
    WINNERS.lock().clear();
}

/// Extracts a normalized lowercase hostname (without leading `www.`).
pub fn extract_host(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let host = url::Url::parse(&with_scheme)
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_string()))
        .unwrap_or_else(|| {
            trimmed
                .split("://")
                .last()
                .unwrap_or(trimmed)
                .split('/')
                .next()
                .unwrap_or("")
                .split('?')
                .next()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .to_string()
        });
    let norm = host.trim().to_ascii_lowercase();
    let norm = norm.strip_prefix("www.").unwrap_or(&norm);
    if norm.is_empty() {
        None
    } else {
        Some(norm.to_string())
    }
}

/// Expands an HLS proxy template (e.g. `eu.luminous.dev/live/$channel`) for `channel_login` with Twitch
/// query parameters (`allow_source`, `allow_audio_only`, `fast_bread`, `include_unavailable`, `supported_codecs`).
pub fn expand_hls_proxy_url(
    template: &str,
    channel_login: &str,
    supported_codecs: Option<&str>,
    low_latency: bool,
    add_query_params: bool,
) -> Option<String> {
    let trimmed = template.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let clean_ch = channel_login.trim().to_ascii_lowercase();
    let replaced = with_scheme
        .replace("$channel", &clean_ch)
        .replace("{channel}", &clean_ch);
    if !add_query_params {
        return Some(replaced);
    }

    let mut parsed = match url::Url::parse(&replaced) {
        Ok(u) => u,
        Err(_) => return Some(replaced),
    };
    let existing_keys: HashSet<String> = parsed
        .query_pairs()
        .map(|(k, _)| k.to_ascii_lowercase())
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
        if let Some(codecs) = supported_codecs.map(str::trim).filter(|s| !s.is_empty()) {
            if !existing_keys.contains("supported_codecs") {
                qp.append_pair("supported_codecs", codecs);
            }
        }
    }
    Some(parsed.to_string())
}

/// Exact Android 1.4.22 `TvAdblockBackupPolicy.detectUserRegion(timeZoneId)` parity.
pub fn detect_user_region(time_zone_id: Option<&str>) -> ProxyRegion {
    let tz = time_zone_id.unwrap_or("").trim().to_ascii_lowercase();
    if tz.starts_with("asia/")
        || tz.starts_with("australia/")
        || tz.starts_with("pacific/auckland")
        || tz.starts_with("pacific/tokyo")
    {
        return ProxyRegion::As;
    }
    if tz.starts_with("brazil/")
        || tz.contains("sao_paulo")
        || tz.contains("buenos_aires")
        || tz.contains("santiago")
        || tz.contains("bogota")
        || tz.contains("lima")
        || tz.contains("montevideo")
        || tz.contains("caracas")
    {
        return ProxyRegion::Sa;
    }
    if tz.starts_with("america/")
        || tz.starts_with("us/")
        || tz.starts_with("canada/")
        || tz.starts_with("mexico/")
        || tz.starts_with("pacific/honolulu")
    {
        return ProxyRegion::Na;
    }
    ProxyRegion::Eu
}

pub fn proxy_host_region(host: &str) -> Option<ProxyRegion> {
    let h = host.trim().to_ascii_lowercase();
    if h.starts_with("lb-na.") || h.starts_with("na.") || h.starts_with("us.") {
        Some(ProxyRegion::Na)
    } else if h.starts_with("lb-sa.") || h.starts_with("sa.") {
        Some(ProxyRegion::Sa)
    } else if h.starts_with("lb-as.") || h.starts_with("as.") {
        Some(ProxyRegion::As)
    } else if h.starts_with("lb-eu") || h.starts_with("eu") || h.contains("nadeko") {
        Some(ProxyRegion::Eu)
    } else {
        None
    }
}

fn proxy_provider_family(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    if h.ends_with("luminous.dev") {
        "luminous".to_string()
    } else if h.ends_with("nadeko.net") {
        "nadeko".to_string()
    } else if h.ends_with("cdn-perfprod.com") {
        "perfprod".to_string()
    } else {
        h
    }
}

/// Exact Android 1.4.22 `TvAdblockBackupPolicy.diversifyLastResortProxies` parity:
/// Reorders automatic last-resort proxies by regional proximity and provider diversity
/// (round-robin across `luminous`, `nadeko`, `perfprod`, etc.) so a single provider outage
/// or distant EU server never stalls midroll recovery for EU, Americas, or Asia viewers.
pub fn diversify_last_resort_proxies(
    candidates: Vec<BackupCandidate>,
    time_zone_id: Option<&str>,
) -> Vec<BackupCandidate> {
    if candidates.len() <= 1 {
        return candidates;
    }
    let user_region = detect_user_region(time_zone_id);
    let region_order: [ProxyRegion; 4] = match user_region {
        ProxyRegion::Na => [ProxyRegion::Na, ProxyRegion::Eu, ProxyRegion::Sa, ProxyRegion::As],
        ProxyRegion::Sa => [ProxyRegion::Sa, ProxyRegion::Na, ProxyRegion::Eu, ProxyRegion::As],
        ProxyRegion::As => [ProxyRegion::As, ProxyRegion::Na, ProxyRegion::Eu, ProxyRegion::Sa],
        ProxyRegion::Eu => [ProxyRegion::Eu, ProxyRegion::Na, ProxyRegion::As, ProxyRegion::Sa],
    };
    let region_rank = |cand: &BackupCandidate| -> usize {
        match cand.proxy_host.as_deref().and_then(proxy_host_region) {
            None => 0,
            Some(r) => region_order
                .iter()
                .position(|&x| x == r)
                .unwrap_or(region_order.len()),
        }
    };

    let mut indexed: Vec<(usize, BackupCandidate)> = candidates.into_iter().enumerate().collect();
    indexed.sort_by(|(idx_a, a), (idx_b, b)| {
        region_rank(a).cmp(&region_rank(b)).then_with(|| idx_a.cmp(idx_b))
    });

    // Preserve first-seen family insertion order (exact Kotlin LinkedHashMap semantics)
    let mut bucket_keys: Vec<String> = Vec::new();
    let mut buckets: Vec<VecDeque<BackupCandidate>> = Vec::new();
    for (_, cand) in indexed {
        let family = cand
            .proxy_host
            .as_deref()
            .map(proxy_provider_family)
            .unwrap_or_else(|| cand.key());
        if let Some(pos) = bucket_keys.iter().position(|k| k == &family) {
            buckets[pos].push_back(cand);
        } else {
            bucket_keys.push(family);
            let mut q = VecDeque::new();
            q.push_back(cand);
            buckets.push(q);
        }
    }

    let total: usize = buckets.iter().map(|q| q.len()).sum();
    let mut out = Vec::with_capacity(total);
    while out.len() < total {
        let mut progressed = false;
        for q in &mut buckets {
            if let Some(c) = q.pop_front() {
                out.push(c);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    out
}

/// Exact Android 1.4.22 `TvAdblockBackupPolicy.buildLastResortProxyCandidates`:
/// - Uses enabled `configured_proxies` PLUS any disabled built-in regional fallback host
///   matching `user_region` (e.g. `lb-na.cdn-perfprod.com` for Americas users even when
///   seeded disabled in `config.json`), or `DEFAULT_LAST_RESORT_HLS_PROXIES` if none are stored.
/// - Skips `excluded_hosts` (e.g. HTTP 403 geo-blocked on this channel) and failed/cooldown hosts.
/// - Reorders by regional proximity + provider diversity via `diversify_last_resort_proxies`.
pub fn build_last_resort_proxy_candidates<F>(
    channel_login: &str,
    supported_codecs: Option<&str>,
    low_latency: bool,
    configured_proxies: &[HlsProxyEntry],
    excluded_hosts: &HashSet<String>,
    is_host_failed: F,
    time_zone_id: Option<&str>,
) -> Vec<BackupCandidate>
where
    F: Fn(&str) -> bool,
{
    let user_region = detect_user_region(time_zone_id);
    let eligible_custom: Vec<(String, Option<String>)> = configured_proxies
        .iter()
        .filter(|p| {
            let url = p.url_template.trim();
            if url.is_empty() {
                return false;
            }
            if p.enabled {
                return true;
            }
            if let Some(host) = extract_host(url) {
                BUILTIN_REGIONAL_FALLBACK_HOSTS.contains(&host.as_str())
                    && proxy_host_region(&host) == Some(user_region)
            } else {
                false
            }
        })
        .map(|p| {
            let name = p.name.trim();
            (
                p.url_template.trim().to_string(),
                if name.is_empty() {
                    None
                } else {
                    Some(name.to_string())
                },
            )
        })
        .collect();

    let templates: Vec<(String, Option<String>)> = if !eligible_custom.is_empty() {
        eligible_custom
    } else {
        DEFAULT_LAST_RESORT_HLS_PROXIES
            .iter()
            .map(|&tpl| (tpl.to_string(), None))
            .collect()
    };

    let mut seen_hosts: HashSet<String> = excluded_hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let mut raw = Vec::with_capacity(templates.len());
    for (tpl, name) in templates {
        let Some(host) = extract_host(&tpl) else {
            continue;
        };
        if seen_hosts.contains(&host) || is_host_failed(&host) {
            continue;
        }
        let Some(expanded) =
            expand_hls_proxy_url(&tpl, channel_login, supported_codecs, low_latency, true)
        else {
            continue;
        };
        seen_hosts.insert(host.clone());
        raw.push(BackupCandidate::proxy(expanded, host, name, false));
    }
    diversify_last_resort_proxies(raw, time_zone_id)
}

/// Exact Android 1.4.23 `TvAdblockBackupPolicy.buildClassicSwapCandidates`:
/// 1. User-configured ads-only proxies first (if any).
/// 2. Source-quality direct profiles first (`ps4/site`, `android/site`, `web/frontpage`, `web/site`,
///    `ios/site`, `ps5/site`), then `android/autoplay`, `android/picture-by-picture`, and remaining web
///    fallbacks. When `include_signed_in_fallback` is true, each of the 7 core profiles alternates
///    **signed-in -> anonymous** right in place.
/// 3. Reachable built-in regional last-resort HLS proxies strictly at the end (only touched if every
///    direct candidate fails or carries ads).
/// 4. Applies 15-min session winner priority without ever banning any direct player.
pub fn build_classic_swap_candidates(
    user_ads_only_proxies: &[BackupCandidate],
    last_resort_proxies: &[BackupCandidate],
    winner: Option<(&str, bool)>,
    include_signed_in_fallback: bool,
    is_midroll: bool,
) -> Vec<BackupCandidate> {
    let preroll_only = classic_swap_preroll_only_keys();
    let direct: Vec<BackupCandidate> = classic_swap_default_direct_candidates()
        .into_iter()
        .filter(|c| !(is_midroll && preroll_only.contains(&c.key())))
        .collect();

    let direct_expanded = if include_signed_in_fallback {
        let signed_in_autoplay = classic_swap_signed_in_autoplay_candidate();
        let anon_autoplay_key = signed_in_autoplay.with_auth_token(false).key();
        let mut out = Vec::with_capacity(direct.len() + 4);
        let mut seen = HashSet::with_capacity(direct.len() + 4);
        let mut push_unique = |c: BackupCandidate| {
            if seen.insert(c.key()) {
                out.push(c);
            }
        };

        // 1) Preroll-only head (ps4/site) first when not in a midroll
        for c in direct.iter().filter(|c| preroll_only.contains(&c.key())) {
            push_unique(c.clone());
        }
        // 2) Connected non-Web Source winners next (android/site, ios/site, android/mobile_feed)
        for c in classic_swap_signed_in_source_candidates() {
            push_unique(c);
        }
        // 3) Anonymous Source profiles (web/site, ios/site, android/site, android/mobile_feed, web/frontpage)
        for c in direct
            .iter()
            .filter(|c| !preroll_only.contains(&c.key()) && c.key() != anon_autoplay_key)
        {
            push_unique(c.clone());
        }
        // 4) Low/mid-quality safety net (connected then anonymous) right before last-resort proxies
        push_unique(signed_in_autoplay);
        for c in direct.iter().filter(|c| c.key() == anon_autoplay_key) {
            push_unique(c.clone());
        }
        out
    } else {
        direct
    };

    let user_keys: HashSet<String> = user_ads_only_proxies.iter().map(|c| c.key()).collect();
    let deduped_last_resort: Vec<BackupCandidate> = last_resort_proxies
        .iter()
        .filter(|p| !user_keys.contains(&p.key()))
        .cloned()
        .collect();

    let mut combined = Vec::with_capacity(
        user_ads_only_proxies.len() + direct_expanded.len() + deduped_last_resort.len(),
    );
    combined.extend(user_ads_only_proxies.iter().cloned());
    combined.extend(direct_expanded);
    combined.extend(deduped_last_resort);

    apply_winner_priority(combined, winner)
}

/// Compact direct-only anonymous candidates for live hover previews:
/// promotes ONLY direct winners, NEVER proxy winners, and NEVER includes public proxies.
pub fn build_preview_anonymous_candidates(winner: Option<(&str, bool)>) -> Vec<BackupCandidate> {
    let base = preview_anonymous_candidates();
    match winner {
        Some((key, false)) if !key.is_empty() => apply_winner_priority(base, Some((key, false))),
        _ => base,
    }
}

/// Exact Android 1.4.22 `TvAdblockBackupPolicy.applyWinnerPriority`:
/// - User-configured ads-only proxies stay untouched at the front.
/// - Direct winner -> promoted to #1 right after user proxies.
/// - Last-resort proxy winner -> keeps #1 direct player FIRST (immediate return to direct once ads
///   clear), places winning proxy #2 for <1s fallback, and keeps all remaining candidates behind it.
pub fn apply_winner_priority(
    candidates: Vec<BackupCandidate>,
    winner: Option<(&str, bool)>,
) -> Vec<BackupCandidate> {
    let Some((winner_key, winner_is_proxy)) = winner else {
        return candidates;
    };
    if winner_key.is_empty() || candidates.len() <= 1 {
        return candidates;
    }

    let (user_proxies, rest): (Vec<_>, Vec<_>) = candidates
        .into_iter()
        .partition(|c| c.is_user_configured_proxy);

    let Some(win_idx) = rest.iter().position(|c| c.key() == winner_key) else {
        let mut out = user_proxies;
        out.extend(rest);
        return out;
    };

    let mut without_winner = rest;
    let winner_cand = without_winner.remove(win_idx);

    let mut reordered_rest = Vec::with_capacity(without_winner.len() + 1);
    if !winner_is_proxy {
        reordered_rest.push(winner_cand);
        reordered_rest.extend(without_winner);
    } else if let Some(top_direct_idx) = without_winner.iter().position(|c| !c.is_proxy) {
        let top_direct = without_winner.remove(top_direct_idx);
        reordered_rest.push(top_direct);
        reordered_rest.push(winner_cand);
        reordered_rest.extend(without_winner);
    } else {
        reordered_rest.push(winner_cand);
        reordered_rest.extend(without_winner);
    }

    let mut out = user_proxies;
    out.extend(reordered_rest);
    out
}

/// Exact Android 1.4.22 `TvAdblockBackupPolicy.probeCandidates`:
/// - Always probes `candidates[0]` ALONE first (1 single request when #1 succeeds).
/// - If `use_pairs_after_first == true`: probes remaining candidates in pairs of 2 concurrently
///   with `pair_priority_grace_ms` (250ms) so higher-priority `a` wins if it finishes slightly after `b`.
pub async fn probe_candidates<T, F, Fut>(
    candidates: Vec<BackupCandidate>,
    use_pairs_after_first: bool,
    pair_priority_grace_ms: u64,
    probe: F,
) -> Option<(BackupCandidate, T)>
where
    F: Fn(BackupCandidate) -> Fut,
    Fut: Future<Output = Option<T>>,
{
    if candidates.is_empty() {
        return None;
    }

    let mut iter = candidates.into_iter();
    let first = iter.next()?;
    if let Some(res) = probe(first.clone()).await {
        return Some((first, res));
    }

    if !use_pairs_after_first {
        for cand in iter {
            if let Some(res) = probe(cand.clone()).await {
                return Some((cand, res));
            }
        }
        return None;
    }

    while let Some(a) = iter.next() {
        let Some(b) = iter.next() else {
            if let Some(res) = probe(a.clone()).await {
                return Some((a, res));
            }
            break;
        };

        let fut_a = probe(a.clone());
        let fut_b = probe(b.clone());
        tokio::pin!(fut_a);
        tokio::pin!(fut_b);

        let pair_res = tokio::select! {
            ra = &mut fut_a => {
                if let Some(val_a) = ra {
                    Some((a, val_a))
                } else {
                    fut_b.await.map(|val_b| (b, val_b))
                }
            }
            rb = &mut fut_b => {
                if let Some(val_b) = rb {
                    if pair_priority_grace_ms > 0 {
                        match tokio::time::timeout(
                            Duration::from_millis(pair_priority_grace_ms),
                            &mut fut_a,
                        ).await {
                            Ok(Some(val_a)) => Some((a, val_a)),
                            _ => Some((b, val_b)),
                        }
                    } else {
                        Some((b, val_b))
                    }
                } else {
                    fut_a.await.map(|val_a| (a, val_a))
                }
            }
        };

        if pair_res.is_some() {
            return pair_res;
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use xtra_core::config::default_builtin_hls_proxies;

    static TEST_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

    #[test]
    fn classic_swap_keeps_source_direct_players_first_alternates_auth_and_keeps_proxies_last() {
        assert!(xtra_twitch::uses_web_client_id_for_platform("ps4"));
        assert!(!xtra_twitch::uses_web_client_id_for_platform("android"));

        let last_resort = build_last_resort_proxy_candidates(
            "cauettv",
            Some("av1,h265,h264"),
            true,
            &[],
            &HashSet::new(),
            |_| false,
            Some("Europe/Paris"),
        );

        // Logged-out preroll order: 7 shortlisted direct players (ps4/site first), proxies strictly last
        let logged_out = build_classic_swap_candidates(&[], &last_resort, None, false, false);
        assert!(logged_out.iter().all(|c| !c.use_auth_token));
        assert!(logged_out.iter().take(7).all(|c| !c.is_proxy));
        assert_eq!(format!("{}/{}", logged_out[0].platform, logged_out[0].player_type), "ps4/site");
        assert_eq!(format!("{}/{}", logged_out[1].platform, logged_out[1].player_type), "web/site");
        assert_eq!(format!("{}/{}", logged_out[2].platform, logged_out[2].player_type), "ios/site");
        assert_eq!(format!("{}/{}", logged_out[3].platform, logged_out[3].player_type), "android/site");
        assert_eq!(format!("{}/{}", logged_out[4].platform, logged_out[4].player_type), "android/mobile_feed");
        assert_eq!(format!("{}/{}", logged_out[5].platform, logged_out[5].player_type), "web/frontpage");
        assert_eq!(format!("{}/{}", logged_out[6].platform, logged_out[6].player_type), "android/autoplay");
        let first_proxy_idx = logged_out.iter().position(|c| c.is_proxy).unwrap();
        assert_eq!(first_proxy_idx, 7);
        assert!(logged_out[first_proxy_idx..].iter().all(|c| c.is_proxy && !c.is_user_configured_proxy));

        // Midroll skips ps4/site automatically -> 6 anonymous direct candidates
        let logged_out_midroll = build_classic_swap_candidates(&[], &last_resort, None, false, true);
        assert!(!logged_out_midroll.iter().any(|c| c.platform == "ps4"));
        assert_eq!(format!("{}/{}", logged_out_midroll[0].platform, logged_out_midroll[0].player_type), "web/site");
        assert_eq!(logged_out_midroll.iter().position(|c| c.is_proxy).unwrap(), 6);

        // Signed-in midroll order (Android 1.4.27): 3 connected non-Web Source -> 5 anon Source -> auth/anon autoplay -> proxies
        let signed_in = build_classic_swap_candidates(&[], &last_resort, None, true, true);
        assert!(!signed_in.iter().any(|c| c.platform == "ps4"));
        assert!(!signed_in.iter().any(|c| c.platform == "web" && c.use_auth_token));
        assert_eq!(format!("{}/{}", signed_in[0].platform, signed_in[0].player_type), "android/site");
        assert!(signed_in[0].use_auth_token);
        assert_eq!(format!("{}/{}", signed_in[1].platform, signed_in[1].player_type), "ios/site");
        assert!(signed_in[1].use_auth_token);
        assert_eq!(format!("{}/{}", signed_in[2].platform, signed_in[2].player_type), "android/mobile_feed");
        assert!(signed_in[2].use_auth_token);
        assert_eq!(format!("{}/{}", signed_in[3].platform, signed_in[3].player_type), "web/site");
        assert!(!signed_in[3].use_auth_token);
        let first_proxy_signed = signed_in.iter().position(|c| c.is_proxy).unwrap();
        assert_eq!(first_proxy_signed, 10);
        assert!(signed_in[..first_proxy_signed].iter().all(|c| !c.is_proxy));
        assert!(signed_in[first_proxy_signed..].iter().all(|c| c.is_proxy && !c.is_user_configured_proxy));
    }

    #[test]
    fn backup_candidate_badge_and_probing_labels_match_android_1423() {
        let ps4 = BackupCandidate::direct("ps4", "site");
        assert_eq!(ps4.badge_label(Some("1080p")), "ps4 · 1080p");
        assert_eq!(ps4.probing_badge_label(), "ps4…");

        assert_eq!(BackupCandidate::direct("ps5", "site").badge_label(Some("720p")), "ps5 · 720p");
        assert_eq!(BackupCandidate::direct("ios", "site").badge_label(None), "ios");

        let android_site = BackupCandidate::direct_with_cid("android", "site", xtra_twitch::ANDROID_CLIENT_ID);
        assert_eq!(android_site.badge_label(Some("1080p")), "android · 1080p");
        assert_eq!(android_site.probing_badge_label(), "android…");

        let android_mf = BackupCandidate::direct_with_cid(
            "android",
            "mobile_feed",
            xtra_twitch::ANDROID_CLIENT_ID,
        );
        assert_eq!(android_mf.badge_label(Some("1080p")), "mobile feed · 1080p");
        assert_eq!(android_mf.probing_badge_label(), "mobile feed…");

        let android_pbp = BackupCandidate::direct_with_cid(
            "android",
            "picture-by-picture",
            xtra_twitch::ANDROID_CLIENT_ID,
        );
        assert_eq!(android_pbp.badge_label(Some("360p")), "android pbp · 360p");
        assert_eq!(android_pbp.probing_badge_label(), "android pbp…");

        let proxy = BackupCandidate::proxy(
            "https://eu.luminous.dev/live/test".to_string(),
            "eu.luminous.dev".to_string(),
            None,
            false,
        );
        assert_eq!(proxy.probing_badge_label(), "Proxy EU Luminous…");
        assert_eq!(proxy.badge_label(Some("1080p")), "Proxy EU Luminous · 1080p");
    }

    #[test]
    fn proxy_prewarm_rate_limits_per_host_and_skips_already_failed() {
        let _g = TEST_LOCK.lock();
        clear_prewarm_for_test();
        let t0 = 5_000_000u64;
        assert!(should_prewarm_host_at("lb-eu.cdn-perfprod.com", false, t0));
        assert!(!should_prewarm_host_at("lb-eu.cdn-perfprod.com", false, t0 + 60_000));
        assert!(!should_prewarm_host_at(
            "LB-EU.CDN-PERFPROD.COM",
            false,
            t0 + PREWARM_INTERVAL_MS - 1
        ));
        assert!(should_prewarm_host_at(
            "lb-eu.cdn-perfprod.com",
            false,
            t0 + PREWARM_INTERVAL_MS
        ));
        // Already-failed host is skipped
        assert!(!should_prewarm_host_at("eu3.luminous.dev", true, t0 + 1_000));
        assert!(should_prewarm_host_at("eu3.luminous.dev", false, t0 + 10 * 60_000 + 1));
        clear_prewarm_for_test();
    }

    #[test]
    fn last_resort_proxies_favor_regional_proximity_and_diversify_providers() {
        let builtins = default_builtin_hls_proxies();

        // North American viewer: lb-na.cdn-perfprod.com auto-included even though seeded disabled,
        // and placed at #0 ahead of EU proxies, with diverse providers (perfprod, luminous, nadeko)!
        let na = build_last_resort_proxy_candidates(
            "lirik",
            Some("av1,h265,h264"),
            true,
            &builtins,
            &HashSet::new(),
            |_| false,
            Some("America/New_York"),
        );
        assert_eq!(na[0].proxy_host.as_deref(), Some("lb-na.cdn-perfprod.com"));
        let na_top3_families: HashSet<String> = na
            .iter()
            .take(3)
            .filter_map(|c| c.proxy_host.as_deref().map(proxy_provider_family))
            .collect();
        assert_eq!(na_top3_families.len(), 3, "Top 3 proxies must span 3 different providers");

        // European viewer: starts with diverse EU providers (no 3 consecutive luminous hosts!)
        let eu = build_last_resort_proxy_candidates(
            "samueletienne",
            Some("av1,h265,h264"),
            true,
            &builtins,
            &HashSet::new(),
            |_| false,
            Some("Europe/Paris"),
        );
        let eu_top3_families: HashSet<String> = eu
            .iter()
            .take(3)
            .filter_map(|c| c.proxy_host.as_deref().map(proxy_provider_family))
            .collect();
        assert_eq!(eu_top3_families.len(), 3);
        assert!(eu[0].proxy_host.as_deref().unwrap().starts_with("eu."));

        // Asian viewer: puts Asian proxies first (as.luminous / lb-as)
        let asia = build_last_resort_proxy_candidates(
            "fps_shaka",
            Some("av1,h265,h264"),
            true,
            &builtins,
            &HashSet::new(),
            |_| false,
            Some("Asia/Tokyo"),
        );
        assert_eq!(
            proxy_host_region(asia[0].proxy_host.as_deref().unwrap()),
            Some(ProxyRegion::As)
        );

        // South American viewer: auto-includes lb-sa.cdn-perfprod.com at #0
        let sa = build_last_resort_proxy_candidates(
            "gaules",
            Some("av1,h265,h264"),
            true,
            &builtins,
            &HashSet::new(),
            |_| false,
            Some("America/Sao_Paulo"),
        );
        assert_eq!(sa[0].proxy_host.as_deref(), Some("lb-sa.cdn-perfprod.com"));
    }

    #[test]
    fn proxy_winner_keeps_top_direct_first_and_places_proxy_second() {
        let _g = TEST_LOCK.lock();
        clear_winners_for_test();
        let last_resort = build_last_resort_proxy_candidates(
            "lirik",
            Some("av1,h265,h264"),
            true,
            &[],
            &HashSet::new(),
            |_| false,
            Some("America/New_York"),
        );
        let winning_proxy = last_resort[0].clone();
        record_winner(BackupEngine::ClassicSwap, &winning_proxy);
        let winner = current_winner(BackupEngine::ClassicSwap);
        let ordered = build_classic_swap_candidates(
            &[],
            &last_resort,
            winner.as_ref().map(|(k, p)| (k.as_str(), *p)),
            false,
            false,
        );
        assert!(!ordered[0].is_proxy, "Direct #1 must stay first to return to direct asap");
        assert_eq!(format!("{}/{}", ordered[0].platform, ordered[0].player_type), "ps4/site");
        assert_eq!(ordered[1].key(), winning_proxy.key(), "Winning proxy must be #2");
        clear_winners_for_test();
    }

    #[tokio::test]
    async fn probe_candidates_probes_first_alone_and_honors_pair_priority_grace() {
        let cands = vec![
            BackupCandidate::direct("android", "autoplay"),
            BackupCandidate::direct("web", "frontpage"),
            BackupCandidate::direct("web", "site"),
        ];
        let count = Arc::new(AtomicUsize::new(0));
        let c_ref = count.clone();
        let res = probe_candidates(cands.clone(), true, 250, move |cand| {
            let cnt = c_ref.clone();
            async move {
                cnt.fetch_add(1, Ordering::SeqCst);
                if cand.player_type == "autoplay" {
                    Some("ok")
                } else {
                    None
                }
            }
        })
        .await;
        assert_eq!(res.unwrap().0.player_type, "autoplay");
        assert_eq!(count.load(Ordering::SeqCst), 1, "Candidate #1 must be probed alone");

        // Now #1 fails; in pair (frontpage, site), site finishes at 10ms while frontpage finishes at 60ms (<250ms grace) -> frontpage wins!
        let res2 = probe_candidates(cands, true, 250, move |cand| async move {
            match cand.player_type.as_str() {
                "autoplay" => None,
                "frontpage" => {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    Some("frontpage")
                }
                "site" => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    Some("site")
                }
                _ => None,
            }
        })
        .await;
        assert_eq!(res2.unwrap().0.player_type, "frontpage");
    }
}
