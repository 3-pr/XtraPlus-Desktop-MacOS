use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;
use url::Url;

static BRAND_AD_TITLE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^[A-Za-z][\w .-]{0,40}\|[\w-]{4,}$").unwrap());
static NUMERIC_AD_TITLE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\d{6,}$").unwrap());
static STRONG_AD_ID_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)ID="(?:stitched-ad|ad-|preroll-|midroll-)"#).unwrap());
static URI_ATTR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"URI="([^"]+)""#).unwrap());
static DATERANGE_START_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"START-DATE="([^"]+)""#).unwrap());
static DATERANGE_ID_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?:^|,)ID="([^"]+)""#).unwrap());
static DATERANGE_DUR_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?:^|,)DURATION=([\d.]+)"#).unwrap());
static DATERANGE_PLANNED_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"PLANNED-DURATION=([\d.]+)"#).unwrap());
static DATERANGE_POS_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)X-TV-TWITCH-AD-POD-POSITION="?(\d+)"#).unwrap());
static DATERANGE_LEN_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)X-TV-TWITCH-AD-POD-LENGTH="?(\d+)"#).unwrap());
static DATERANGE_ROLL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)X-TV-TWITCH-AD-ROLL-TYPE="?([A-Za-z]+)"#).unwrap());
static SUPPRESS_TRUE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)SUPPRESS="true""#).unwrap());
static VALUE_TRUE_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"(?i)VALUE="true""#).unwrap());
static STREAM_SOURCE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r#"(?i)X-TV-TWITCH-STREAM-SOURCE="[^"]+""#).unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentClass {
    Content,
    Ad,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistVerdict {
    Master,
    Empty,
    Clean,
    FullAd,
    PartialAd,
}

#[derive(Debug, Clone)]
pub struct MasterVariant {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub bandwidth: u64,
    pub frame_rate: f64,
    pub codecs: String,
}

impl MasterVariant {
    pub fn label(&self) -> String {
        if self.height == 0 {
            "Audio".to_string()
        } else if self.frame_rate.is_finite() && self.frame_rate > 0.5 {
            format!("{}p{}", self.height, self.frame_rate.round() as u32)
        } else {
            format!("{}p", self.height)
        }
    }

    pub fn video_codec_family(&self) -> &'static str {
        normalize_video_codec_family(&self.codecs)
    }
}

pub fn normalize_video_codec_family(codecs: &str) -> &'static str {
    for raw in codecs.split(',') {
        let token = raw.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token.starts_with("avc1") || token.starts_with("avc3") || token == "h264" {
            return "avc1";
        }
        if token.starts_with("hev1")
            || token.starts_with("hvc1")
            || token == "h265"
            || token == "hevc"
        {
            return "hevc";
        }
        if token.starts_with("av01") || token == "av1" {
            return "av01";
        }
    }
    ""
}

#[derive(Debug, Clone)]
pub struct HlsSegment {
    pub uri: String,
    pub duration_sec: f64,
    pub title: String,
    pub pdt_iso: Option<String>,
    pub pdt_ms: Option<i64>,
    pub map_line: Option<String>,
    pub key_line: Option<String>,
    pub byte_range_line: Option<String>,
    pub has_discontinuity: bool,
    pub class: SegmentClass,
}

#[derive(Debug, Clone)]
pub struct ParsedAdPod {
    pub id: String,
    pub roll_type: Option<String>,
    pub position: u32,
    pub length: u32,
    pub start_wall_ms: Option<i64>,
    pub end_wall_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ParsedMediaPlaylist {
    pub verdict: PlaylistVerdict,
    pub header_lines: Vec<String>,
    pub target_duration: u32,
    pub media_sequence: u64,
    pub discontinuity_sequence: u64,
    pub segments: Vec<HlsSegment>,
    pub prefetch_lines: Vec<String>,
    pub active_map_line: Option<String>,
    pub prefetch_ad_count: usize,
    pub has_active_ad_at_live_edge: bool,
    pub any_ad: bool,
}

impl ParsedMediaPlaylist {
    pub fn has_prefetch_ad(&self) -> bool {
        self.prefetch_ad_count > 0
    }

    /// Exact port of XtraPlus `ParsedPlaylist::cleanTailOnly()` — returns trailing clean segments after the last ad.
    pub fn clean_tail_only(&self) -> Self {
        let Some(last_ad_idx) = self.segments.iter().rposition(|s| s.class == SegmentClass::Ad) else {
            return self.clone();
        };
        let tail = self.segments[last_ad_idx + 1..].to_vec();
        Self {
            verdict: if tail.is_empty() {
                PlaylistVerdict::Empty
            } else {
                PlaylistVerdict::Clean
            },
            header_lines: self.header_lines.clone(),
            target_duration: self.target_duration,
            media_sequence: self.media_sequence + (last_ad_idx + 1) as u64,
            discontinuity_sequence: self.discontinuity_sequence,
            segments: tail,
            prefetch_lines: Vec::new(),
            active_map_line: self.active_map_line.clone(),
            prefetch_ad_count: 0,
            has_active_ad_at_live_edge: false,
            any_ad: false,
        }
    }
}

pub fn resolve_url(base: &str, relative: &str) -> String {
    if relative.starts_with("http://") || relative.starts_with("https://") {
        return relative.to_string();
    }
    Url::parse(base)
        .and_then(|b| b.join(relative))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| relative.to_string())
}

pub fn absolutize_uri_attribute(base_url: &str, line: &str) -> String {
    URI_ATTR_RE
        .replace(line, |caps: &regex::Captures| {
            let abs = resolve_url(base_url, &caps[1]);
            format!("URI=\"{abs}\"")
        })
        .into_owned()
}

pub fn parse_iso_ms(iso: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(iso.trim())
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub fn format_iso_ms(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// Filters portrait/vertical variants (exact port of `TvShadowAdblock.filterMasterAndExtractVariants`).
pub fn filter_master_portrait_and_variants(
    master_url: &str,
    master_text: &str,
) -> (String, Vec<MasterVariant>) {
    let lines: Vec<&str> = master_text.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut variants = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.starts_with("#EXT-X-STREAM-INF:") {
            let url_line = lines.get(i + 1).map(|s| s.trim()).unwrap_or("");
            let (w, h) = parse_resolution(trimmed);
            let is_portrait = (w > 0 && h > w) || trimmed.to_ascii_lowercase().contains("portrait");
            if !is_portrait && !url_line.is_empty() && !url_line.starts_with('#') {
                out.push(line);
                out.push(url_line);
                variants.push(MasterVariant {
                    url: resolve_url(master_url, url_line),
                    width: w,
                    height: h,
                    bandwidth: parse_u64_attr(trimmed, "BANDWIDTH="),
                    frame_rate: parse_f64_attr(trimmed, "FRAME-RATE="),
                    codecs: parse_quoted_attr(trimmed, "CODECS="),
                });
            }
            i += 2;
            continue;
        }
        if trimmed.starts_with("#EXT-X-MEDIA:") && trimmed.to_ascii_lowercase().contains("portrait") {
            i += 1;
            continue;
        }
        out.push(line);
        i += 1;
    }
    (out.join("\n"), variants)
}

/// Extracts Twitch's native `audio_only` variant from a master playlist and emits a pure audio-only
/// HLS master (no `RESOLUTION`, no `VIDEO="audio_only"`, no `#EXT-X-MEDIA:TYPE=VIDEO`) so hls.js / MSE
/// allocates ONLY an AAC audio SourceBuffer with 0% GPU video decoding!
pub fn extract_audio_only_master(
    master_url: &str,
    master_text: &str,
) -> Option<(String, Vec<MasterVariant>)> {
    let lines: Vec<&str> = master_text.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed.starts_with("#EXT-X-STREAM-INF:") {
            let url_line = lines.get(i + 1).map(|s| s.trim()).unwrap_or("");
            let (w, h) = parse_resolution(trimmed);
            let is_audio_only = trimmed.contains("VIDEO=\"audio_only\"")
                || trimmed.to_ascii_lowercase().contains("name=\"audio only\"")
                || (w == 0 && h == 0 && !trimmed.contains("RESOLUTION="));
            if is_audio_only && !url_line.is_empty() && !url_line.starts_with('#') {
                let abs = resolve_url(master_url, url_line);
                let bw = parse_u64_attr(trimmed, "BANDWIDTH=").max(64_000);
                let raw_codecs = parse_quoted_attr(trimmed, "CODECS=");
                let audio_codec = raw_codecs
                    .split(',')
                    .map(|c| c.trim())
                    .find(|c| {
                        let lc = c.to_ascii_lowercase();
                        lc.starts_with("mp4a") || lc.starts_with("opus") || lc.starts_with("ac-3")
                    })
                    .unwrap_or("mp4a.40.2")
                    .to_string();
                let master = format!(
                    "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH={bw},CODECS=\"{audio_codec}\"\n{abs}\n"
                );
                let variant = MasterVariant {
                    url: abs,
                    width: 0,
                    height: 0,
                    bandwidth: bw,
                    frame_rate: 0.0,
                    codecs: audio_codec,
                };
                return Some((master, vec![variant]));
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Keeps only `#EXT-X-STREAM-INF` variants matching `codec_family` (e.g. `"avc1"`), exact port of `TvShadowAdblock.kt:280`.
pub fn filter_master_to_codec_family(master_text: &str, codec_family: &str) -> String {
    let lines: Vec<&str> = master_text.lines().collect();
    let mut out = Vec::with_capacity(lines.len());
    let mut kept = 0usize;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.starts_with("#EXT-X-STREAM-INF:") {
            let url_line = lines.get(i + 1).copied();
            let fam = normalize_video_codec_family(&parse_quoted_attr(trimmed, "CODECS="));
            if fam.is_empty() || fam == codec_family {
                out.push(line);
                if let Some(u) = url_line {
                    out.push(u);
                }
                kept += 1;
            }
            i += 2;
            continue;
        }
        out.push(line);
        i += 1;
    }
    if kept > 0 {
        out.join("\n")
    } else {
        master_text.to_string()
    }
}

/// Strips `CAN-SKIP-UNTIL` / `CAN-SKIP-DATERANGES` from `#EXT-X-SERVER-CONTROL` on passthrough playlists
/// so full playlists (with `#EXT-X-PROGRAM-DATE-TIME` and `#EXT-X-MAP` intact) are always requested.
/// Exact port of `TvShadowAdblock.disableDeltaSkipping`.
pub fn disable_delta_skipping(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("can-skip-until") && !lower.contains("can-skip-dateranges") {
        return text.to_string();
    }
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed
            .to_ascii_uppercase()
            .starts_with("#EXT-X-SERVER-CONTROL:")
        {
            if let Some(colon) = trimmed.find(':') {
                let prefix = &trimmed[..=colon];
                let attrs = split_attributes_respecting_quotes(&trimmed[colon + 1..]);
                let kept: Vec<String> = attrs
                    .into_iter()
                    .filter(|a| {
                        let k = a.split('=').next().unwrap_or("").trim().to_ascii_uppercase();
                        k != "CAN-SKIP-UNTIL" && k != "CAN-SKIP-DATERANGES"
                    })
                    .collect();
                if !kept.is_empty() {
                    out.push(format!("{prefix}{}", kept.join(",")));
                }
            }
        } else {
            out.push(line.to_string());
        }
    }
    let mut joined = out.join("\n");
    if text.ends_with('\n') && !joined.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

/// Extracts Twitch's authoritative live server timestamp (Unix epoch ms) from
/// `#EXT-X-TWITCH-INFO:...,SERVER-TIME="1796913933.06"`.
/// Exact parity with XtraPlus Android `TwitchClock.onTwitchInfoLine` (cancelling local Windows clock drift).
/// NOTE: Deliberately ignores `#EXT-X-DATERANGE:ID="playlist-creation-...",X-SERVER-TIME="..."` because
/// Twitch freezes `playlist-creation` at session start instead of advancing it on subsequent polls!
pub fn parse_twitch_server_time_ms(text: &str) -> Option<i64> {
    for raw in text.lines() {
        let trimmed = raw.trim();
        let Some(body) = trimmed.strip_prefix("#EXT-X-TWITCH-INFO:") else {
            continue;
        };
        for attr in split_attributes_respecting_quotes(body) {
            let Some((k, v)) = attr.split_once('=') else {
                continue;
            };
            if k.trim().eq_ignore_ascii_case("SERVER-TIME") {
                let clean = v.trim().trim_matches('"');
                if let Ok(secs) = clean.parse::<f64>() {
                    if secs.is_finite() && secs >= 1_700_000_000.0 {
                        return Some((secs * 1000.0).round() as i64);
                    }
                }
            }
        }
    }
    None
}

/// Rewrites `#EXT-X-TARGETDURATION:<N>` down to the true `ceil(max #EXTINF)` of the playlist
/// (minimum 2s). Twitch sends `TARGETDURATION:6` on live streams even though every live segment is
/// `2.000s`, which makes `hls.js` clamp `liveSyncPosition` to `edge - 6s` AND wait ~6s between
/// playlist refreshes! Clamping to the actual max segment duration (RFC 8216 compliant) unlocks
/// true 2s polling and 2.0s / 3.0s live edge sync.
pub fn normalize_live_target_duration(text: &str, parsed: &ParsedMediaPlaylist) -> String {
    if parsed.segments.is_empty() {
        return text.to_string();
    }
    let true_td = parsed
        .segments
        .iter()
        .map(|s| s.duration_sec.round() as u32)
        .max()
        .unwrap_or(2)
        .max(2);
    if parsed.target_duration <= true_td {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.trim().starts_with("#EXT-X-TARGETDURATION:") {
            out.push_str(&format!("#EXT-X-TARGETDURATION:{true_td}\n"));
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Promotes clean `#EXT-X-TWITCH-PREFETCH:<uri>` live-edge lines into standard 2.0s HLS segments
/// (`#EXT-X-PROGRAM-DATE-TIME` + `#EXTINF:2.000,live` + URI) matching XtraPlus Android `HlsPlaylistParser.java:1596`:
/// Promotes up to **2** clean `#EXT-X-TWITCH-PREFETCH` directives on BOTH MPEG-TS (`.ts`, H.264) and CMAF
/// multi-`moof` fMP4 (`.mp4`/`.m4s`, 1440p60 HEVC/AV1) so `hls.js >= 1.7.5` (`progressive: true`) streams
/// Prefetch #2 continuously chunk-by-chunk as Twitch encodes it (eliminating the 2s buffer sawtooth on both
/// 1080p60 and 1440p60, matching XtraPlus Android `HlsPlaylistParser.java`!).
/// NEVER promotes when any ad is active at live edge or inside any prefetch segment.
pub fn promote_clean_twitch_prefetches(
    base_url: &str,
    text: &str,
    parsed: &ParsedMediaPlaylist,
) -> (String, usize) {
    let base_text = normalize_live_target_duration(text, parsed);
    if parsed.prefetch_lines.is_empty()
        || parsed.has_prefetch_ad()
        || parsed.has_active_ad_at_live_edge
        || parsed.segments.is_empty()
    {
        return (base_text, 0);
    }

    let max_prefetch = 2usize;

    let mut next_pdt_ms = parsed.segments.last().and_then(|last| {
        last.pdt_ms
            .map(|p| p + (last.duration_sec * 1000.0).round().max(1.0) as i64)
    });

    let mut out = String::with_capacity(base_text.len() + 256);
    let mut promoted = 0usize;
    let mut stopped_on_ad = false;

    for raw in base_text.lines() {
        let trimmed = raw.trim();
        if let Some(pref_raw) = trimmed.strip_prefix("#EXT-X-TWITCH-PREFETCH:") {
            if stopped_on_ad || promoted >= max_prefetch {
                continue;
            }
            let pref_uri = pref_raw.trim();
            if pref_uri.is_empty() {
                continue;
            }
            let abs_uri = resolve_url(base_url, pref_uri);
            let lp = abs_uri.to_ascii_lowercase();
            if lp.contains("/stitched/")
                || lp.contains("amazon-adsystem")
                || lp.contains("/ad/")
                || lp.contains("/ads/")
                || lp.contains("adsegment")
            {
                stopped_on_ad = true;
                continue;
            }
            if let Some(pdt) = next_pdt_ms {
                let iso = format_iso_ms(pdt);
                if !iso.is_empty() {
                    out.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{iso}\n"));
                }
                next_pdt_ms = Some(pdt + 2_000);
            }
            out.push_str("#EXTINF:2.000,live\n");
            out.push_str(&abs_uri);
            out.push('\n');
            promoted += 1;
        } else {
            out.push_str(raw);
            out.push('\n');
        }
    }

    (out, promoted)
}

#[derive(Default)]
struct VariantSnUrlCache {
    last_base_sn: u64,
    urls: HashMap<u64, String>,
    last_used: Option<Instant>,
}

static SN_URL_STABILIZER: Lazy<Mutex<HashMap<String, VariantSnUrlCache>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn is_ad_like_segment_url(uri: &str) -> bool {
    let lp = uri.to_ascii_lowercase();
    lp.contains("/stitched/")
        || lp.contains("amazon-adsystem")
        || lp.contains("/ad/")
        || lp.contains("/ads/")
        || lp.contains("adsegment")
}

/// Keeps the emitted URL path stable per `(variant_url, media_sequence)` across consecutive live
/// playlist refreshes. Twitch rotates its encrypted CloudFront path token when a segment graduates
/// from `#EXT-X-TWITCH-PREFETCH` (`CvgC...`) to a finalized `#EXTINF` segment (`CpAD...`) with the
/// same `MEDIA-SEQUENCE` number, which triggers `hls.js >= 1.7` strict `media sequence mismatch`
/// `levelParsingError`. Because Twitch's prefetch URL stays valid (HTTP 200 with full bytes) well
/// after graduation, reusing the first-emitted clean URL for that `sn` guarantees 100% URL
/// stability for `hls.js 1.7.5` progressive playback on both 1080p60 TS and 1440p60 fMP4.
pub fn stabilize_media_sequence_urls(variant_url: &str, playlist: &str) -> String {
    let mut base_sn: Option<u64> = None;
    for raw in playlist.lines() {
        let t = raw.trim();
        if let Some(rest) = t.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            base_sn = rest.trim().parse::<u64>().ok();
            break;
        }
    }
    let Some(base_sn) = base_sn else {
        return playlist.to_string();
    };

    let Ok(mut map) = SN_URL_STABILIZER.lock() else {
        return playlist.to_string();
    };
    if map.len() > 32 && !map.contains_key(variant_url) {
        if let Some(oldest_key) = map
            .iter()
            .min_by_key(|(_, v)| v.last_used)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
    }

    let entry = map.entry(variant_url.to_string()).or_default();
    if entry.last_base_sn > 0
        && (base_sn + 4 < entry.last_base_sn || base_sn > entry.last_base_sn.saturating_add(120))
    {
        entry.urls.clear();
    }
    entry.last_base_sn = base_sn;
    entry.last_used = Some(Instant::now());

    let mut out = String::with_capacity(playlist.len() + 64);
    let mut expecting_uri = false;
    let mut seg_idx = 0u64;

    for raw in playlist.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("#EXTINF:") {
            expecting_uri = true;
            out.push_str(raw);
            out.push('\n');
        } else if expecting_uri && !trimmed.is_empty() && !trimmed.starts_with('#') {
            let sn = base_sn.saturating_add(seg_idx);
            seg_idx += 1;
            expecting_uri = false;
            if is_ad_like_segment_url(trimmed) {
                out.push_str(raw);
                out.push('\n');
            } else if let Some(prev_url) = entry.urls.get(&sn) {
                out.push_str(prev_url);
                out.push('\n');
            } else {
                entry.urls.insert(sn, trimmed.to_string());
                out.push_str(raw);
                out.push('\n');
            }
        } else {
            out.push_str(raw);
            out.push('\n');
        }
    }

    let min_keep = base_sn.saturating_sub(48);
    entry.urls.retain(|&k, _| k >= min_keep);
    out
}

/// Looks up the previously stabilized clean URL emitted for `(variant_url, sn)` so `ContinuityWindow`
/// seeding preserves identical URLs for overlapping sequence numbers across passthrough -> splice.
pub fn lookup_stabilized_sn_url(variant_url: &str, sn: u64) -> Option<String> {
    let map = SN_URL_STABILIZER.lock().ok()?;
    map.get(variant_url)?.urls.get(&sn).cloned()
}

fn is_segment_scoped_tag(trimmed: &str) -> bool {
    trimmed.starts_with("#EXTINF:")
        || (trimmed.starts_with("#EXT-X-DISCONTINUITY")
            && !trimmed.starts_with("#EXT-X-DISCONTINUITY-SEQUENCE"))
        || trimmed.starts_with("#EXT-X-PROGRAM-DATE-TIME:")
        || trimmed.starts_with("#EXT-X-KEY:")
        || trimmed.starts_with("#EXT-X-MAP:")
        || trimmed.starts_with("#EXT-X-BYTERANGE:")
}

fn clean_header_line(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with("#EXT-X-START")
        || trimmed.starts_with("#EXT-X-SKIP")
        || trimmed.starts_with("#EXT-X-SERVER-CONTROL")
        || trimmed.starts_with("#EXT-X-PART-INF")
        || trimmed.starts_with("#EXT-X-PART:")
        || trimmed.starts_with("#EXT-X-PRELOAD-HINT")
        || trimmed.starts_with("#EXT-X-RENDITION-REPORT")
    {
        return None;
    }
    if trimmed.starts_with("#EXT-X-DATERANGE:") {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("stitched-ad")
            || lower.contains("twitch-stitched-ad")
            || lower.contains("x-tv-twitch-ad-")
            || STRONG_AD_ID_RE.is_match(trimmed)
        {
            return None;
        }
    }
    let mut cleaned = raw.to_string();
    if cleaned.to_ascii_lowercase().contains("suppress=\"true\"") {
        cleaned = SUPPRESS_TRUE_RE
            .replace_all(&cleaned, "SUPPRESS=\"false\"")
            .into_owned();
    }
    if cleaned.to_ascii_lowercase().contains("data-id=\"suppress\"")
        && cleaned.to_ascii_lowercase().contains("value=\"true\"")
    {
        cleaned = VALUE_TRUE_RE
            .replace_all(&cleaned, "VALUE=\"false\"")
            .into_owned();
    }
    if cleaned
        .to_ascii_lowercase()
        .contains("x-tv-twitch-stream-source")
    {
        cleaned = STREAM_SOURCE_RE
            .replace_all(&cleaned, "X-TV-TWITCH-STREAM-SOURCE=\"live\"")
            .into_owned();
    }
    Some(cleaned)
}

fn parse_ad_daterange_window(trimmed: &str) -> Option<(i64, i64)> {
    let lower = trimmed.to_ascii_lowercase();
    let is_ad = lower.contains("stitched-ad")
        || lower.contains("twitch-stitched-ad")
        || lower.contains("x-tv-twitch-ad-")
        || STRONG_AD_ID_RE.is_match(trimmed);
    if !is_ad {
        return None;
    }
    let body = trimmed.strip_prefix("#EXT-X-DATERANGE:")?;
    let attrs = split_attributes_respecting_quotes(body);
    let mut start_ms: Option<i64> = None;
    let mut end_ms: Option<i64> = None;
    let mut dur_sec: Option<f64> = None;
    let mut planned_sec: Option<f64> = None;
    for attr in attrs {
        let Some((k, v)) = attr.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_uppercase();
        let val = v.trim().trim_matches('"');
        match key.as_str() {
            "START-DATE" => start_ms = parse_iso_ms(val),
            "END-DATE" => end_ms = parse_iso_ms(val),
            "DURATION" => dur_sec = val.parse::<f64>().ok(),
            "PLANNED-DURATION" => planned_sec = val.parse::<f64>().ok(),
            _ => {}
        }
    }
    let start = start_ms?;
    let end = end_ms
        .or_else(|| {
            dur_sec
                .filter(|&d| d > 0.0)
                .map(|d| start + (d * 1000.0).round() as i64)
        })
        .or_else(|| {
            planned_sec
                .filter(|&d| d > 0.0)
                .map(|d| start + (d * 1000.0).round() as i64)
        })?;
    if end > start {
        Some((start, end))
    } else {
        None
    }
}

/// Exact port of `TvShadowAdblock.parseAndClassifyMediaPlaylist`.
pub fn parse_media_playlist(base_url: &str, text: &str) -> ParsedMediaPlaylist {
    if text.contains("#EXT-X-STREAM-INF:") {
        return ParsedMediaPlaylist {
            verdict: PlaylistVerdict::Master,
            header_lines: Vec::new(),
            target_duration: 2,
            media_sequence: 0,
            discontinuity_sequence: 0,
            segments: Vec::new(),
            prefetch_lines: Vec::new(),
            active_map_line: None,
            prefetch_ad_count: 0,
            has_active_ad_at_live_edge: false,
            any_ad: false,
        };
    }

    let lines: Vec<&str> = text.lines().collect();
    let mut header_lines: Vec<String> = Vec::with_capacity(16);
    let mut prefetch_lines: Vec<String> = Vec::with_capacity(4);
    let mut segments: Vec<HlsSegment> = Vec::with_capacity(24);

    let mut target_duration = 2u32;
    let mut media_sequence = 0u64;
    let mut discontinuity_sequence = 0u64;
    let mut stream_source_not_live = false;
    let mut active_map_line: Option<String> = None;
    let mut active_key_line: Option<String> = None;
    let mut in_segments = false;

    let mut cur_duration = 2.0f64;
    let mut cur_title = String::new();
    let mut cur_pdt_iso: Option<String> = None;
    let mut cur_pdt_ms: Option<i64> = None;
    let mut cur_byte_range: Option<String> = None;
    let mut cur_disc = false;
    let mut cur_tags: Vec<String> = Vec::with_capacity(6);

    // Pass 1: collect all ad DATERANGE time windows across the entire playlist
    let mut ad_date_ranges: Vec<(i64, i64)> = Vec::with_capacity(4);
    for raw in &lines {
        let trimmed = raw.trim();
        if trimmed.starts_with("#EXT-X-DATERANGE:") {
            if let Some(w) = parse_ad_daterange_window(trimmed) {
                ad_date_ranges.push(w);
            }
        }
    }

    let mut last_pdt_ms: Option<i64> = None;
    let mut elapsed_since_pdt_ms: f64 = 0.0;
    let mut prefetch_ad_count = 0usize;

    for raw in &lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(pref_uri_raw) = trimmed.strip_prefix("#EXT-X-TWITCH-PREFETCH:") {
            let pref_uri = pref_uri_raw.trim();
            if !pref_uri.is_empty() {
                let abs_pref = resolve_url(base_url, pref_uri);
                let pref_pdt_ms = last_pdt_ms.map(|b| b + elapsed_since_pdt_ms.round() as i64);
                elapsed_since_pdt_ms += 2000.0;
                let pref_mid_ms = pref_pdt_ms.map(|p| p + 1000);
                let pref_in_ad = pref_pdt_ms.map_or(false, |p| {
                    ad_date_ranges.iter().any(|&(s, e)| {
                        (p >= s && p < e) || pref_mid_ms.map_or(false, |m| m >= s && m < e)
                    })
                });
                let lp = abs_pref.to_ascii_lowercase();
                let pref_uri_ad = lp.contains("/stitched/")
                    || lp.contains("amazon-adsystem")
                    || lp.contains("/ad/")
                    || lp.contains("/ads/")
                    || lp.contains("adsegment");
                if pref_in_ad || pref_uri_ad {
                    prefetch_ad_count += 1;
                }
                prefetch_lines.push(format!("#EXT-X-TWITCH-PREFETCH:{abs_pref}"));
            }
            continue;
        }

        if trimmed
            .to_ascii_lowercase()
            .contains("x-tv-twitch-stream-source")
        {
            let lower = trimmed.to_ascii_lowercase();
            let is_live = lower.contains("x-tv-twitch-stream-source=\"live\"")
                || lower.contains("x-tv-twitch-stream-source=live");
            stream_source_not_live = !is_live;
        }

        if !in_segments && !is_segment_scoped_tag(trimmed) {
            if let Some(rest) = trimmed.strip_prefix("#EXT-X-TARGETDURATION:") {
                target_duration = rest.trim().parse().unwrap_or(2);
                header_lines.push(trimmed.to_string());
            } else if let Some(rest) = trimmed.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                media_sequence = rest.trim().parse().unwrap_or(0);
            } else if let Some(rest) = trimmed.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
                discontinuity_sequence = rest.trim().parse().unwrap_or(0);
            } else if trimmed.starts_with("#EXT-X-START") || trimmed.starts_with("#EXT-X-SKIP:") {
                // skip
            } else if let Some(cleaned) = clean_header_line(raw) {
                header_lines.push(cleaned);
            }
            continue;
        }

        in_segments = true;
        if trimmed.starts_with('#') {
            if let Some(after) = trimmed.strip_prefix("#EXTINF:") {
                if let Some((d, t)) = after.split_once(',') {
                    cur_duration = d.trim().parse::<f64>().ok().filter(|&v| v > 0.0).unwrap_or(2.0);
                    cur_title = t.trim().to_string();
                } else {
                    cur_duration = after.trim().parse::<f64>().ok().filter(|&v| v > 0.0).unwrap_or(2.0);
                    cur_title.clear();
                }
            } else if let Some(iso) = trimmed.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                let iso_t = iso.trim().to_string();
                if let Some(ms) = parse_iso_ms(&iso_t) {
                    cur_pdt_ms = Some(ms);
                    last_pdt_ms = Some(ms);
                    elapsed_since_pdt_ms = 0.0;
                }
                cur_pdt_iso = Some(iso_t);
            } else if trimmed.starts_with("#EXT-X-MAP:") {
                let abs_map = absolutize_uri_attribute(base_url, trimmed);
                active_map_line = Some(abs_map.clone());
                cur_tags.push(abs_map);
            } else if trimmed.starts_with("#EXT-X-KEY:") {
                let abs_key = absolutize_uri_attribute(base_url, trimmed);
                active_key_line = Some(abs_key.clone());
                cur_tags.push(abs_key);
            } else if trimmed.starts_with("#EXT-X-BYTERANGE:") {
                cur_byte_range = Some(trimmed.to_string());
            } else if trimmed == "#EXT-X-DISCONTINUITY" {
                cur_disc = true;
            } else if trimmed.starts_with("#EXT-X-PART:")
                || trimmed.starts_with("#EXT-X-PRELOAD-HINT:")
                || trimmed.starts_with("#EXT-X-RENDITION-REPORT:")
                || trimmed.starts_with("#EXT-X-SKIP:")
            {
                // skip LL-HLS partial tags
            } else {
                cur_tags.push(trimmed.to_string());
            }
        } else {
            let abs_uri = resolve_url(base_url, trimmed);
            let seg_pdt_ms = cur_pdt_ms
                .or_else(|| last_pdt_ms.map(|b| b + elapsed_since_pdt_ms.round() as i64));
            let seg_dur_ms = ((cur_duration * 1000.0).round() as i64).max(1);
            elapsed_since_pdt_ms += cur_duration * 1000.0;
            let seg_mid_ms = seg_pdt_ms.map(|p| p + seg_dur_ms / 2);
            let in_ad_range = seg_pdt_ms.map_or(false, |p| {
                ad_date_ranges.iter().any(|&(s, e)| {
                    (p >= s && p < e) || seg_mid_ms.map_or(false, |m| m >= s && m < e)
                })
            });
            let seg_class = classify_segment(
                &cur_title,
                &abs_uri,
                &cur_tags,
                stream_source_not_live,
                in_ad_range,
            );
            segments.push(HlsSegment {
                uri: abs_uri,
                duration_sec: cur_duration,
                title: std::mem::take(&mut cur_title),
                pdt_iso: cur_pdt_iso.take(),
                pdt_ms: seg_pdt_ms,
                map_line: active_map_line.clone(),
                key_line: active_key_line.clone(),
                byte_range_line: cur_byte_range.take(),
                has_discontinuity: cur_disc,
                class: seg_class,
            });
            cur_duration = 2.0;
            cur_pdt_ms = None;
            cur_disc = false;
            cur_tags.clear();
        }
    }

    let any_ad = segments.iter().any(|s| s.class == SegmentClass::Ad);
    let verdict = if segments.is_empty() {
        PlaylistVerdict::Empty
    } else if !any_ad {
        PlaylistVerdict::Clean
    } else if segments.iter().all(|s| s.class == SegmentClass::Ad) {
        PlaylistVerdict::FullAd
    } else {
        PlaylistVerdict::PartialAd
    };

    let has_active_ad_at_live_edge = prefetch_ad_count > 0
        || verdict == PlaylistVerdict::FullAd
        || (verdict == PlaylistVerdict::PartialAd
            && segments
                .last()
                .map(|s| s.class == SegmentClass::Ad)
                .unwrap_or(false));

    ParsedMediaPlaylist {
        verdict,
        header_lines,
        target_duration,
        media_sequence,
        discontinuity_sequence,
        segments,
        prefetch_lines,
        active_map_line,
        prefetch_ad_count,
        has_active_ad_at_live_edge,
        any_ad,
    }
}

fn classify_segment(
    title: &str,
    uri: &str,
    tags: &[String],
    stream_source_not_live: bool,
    in_ad_daterange: bool,
) -> SegmentClass {
    let strong_content = title.eq_ignore_ascii_case("live");
    let title_prefix = title.split('|').next().unwrap_or("").trim();
    let known_ad_brand = title_prefix.eq_ignore_ascii_case("Amazon")
        || title_prefix.eq_ignore_ascii_case("Adform")
        || title_prefix.eq_ignore_ascii_case("DCM");
    let mut strong_ad =
        in_ad_daterange || known_ad_brand || BRAND_AD_TITLE_RE.is_match(title);
    if !strong_ad {
        for tag in tags {
            let tl = tag.to_ascii_lowercase();
            if tl.contains("twitch-stitched-ad")
                || tl.contains("stitched-ad")
                || tl.contains("twitch-ad-quartile")
                || tl.contains("x-tv-twitch-ad-")
                || STRONG_AD_ID_RE.is_match(tag)
            {
                strong_ad = true;
                break;
            }
        }
    }
    let ul = uri.to_ascii_lowercase();
    let tl_seg = title.to_ascii_lowercase();
    let medium_ad = NUMERIC_AD_TITLE_RE.is_match(title)
        || tl_seg.contains("slate")
        || ul.contains("/stitched/")
        || ul.contains("amazon-adsystem")
        || ul.contains("/ad/")
        || ul.contains("/ads/")
        || ul.contains("adsegment")
        || (stream_source_not_live && !strong_content);

    if strong_ad {
        SegmentClass::Ad
    } else if strong_content {
        SegmentClass::Content
    } else if medium_ad {
        SegmentClass::Ad
    } else {
        SegmentClass::Unknown
    }
}

/// Exact port of `TvShadowAdblock.parseAdPodMetadata` (with persistent `ad_times_cache` per ad ID
/// so countdown & progress bar tick smoothly from 0% -> 100%).
pub fn parse_ad_pod_metadata(
    playlist_text: &str,
    live_edge_ms: Option<i64>,
    now_wall_ms: i64,
    ad_times_cache: &mut HashMap<String, (i64, i64)>,
) -> Option<ParsedAdPod> {
    let mut current_id: Option<String> = None;
    let mut current_start: Option<i64> = None;
    let mut current_duration: Option<f64> = None;
    let mut current_position: Option<u32> = None;
    let mut current_length: Option<u32> = None;
    let mut current_roll: Option<String> = None;
    let mut current_is_stitched = false;

    for raw in playlist_text.lines() {
        let tag = raw.trim();
        let lower = tag.to_ascii_lowercase();
        if !tag.starts_with("#EXT-X-DATERANGE")
            || (!lower.contains("stitched") && !lower.contains("x-tv-twitch-ad-"))
        {
            continue;
        }
        let body = tag.strip_prefix("#EXT-X-DATERANGE:").unwrap_or("");
        let is_stitched = lower.contains("stitched");
        let start = DATERANGE_START_RE
            .captures(body)
            .and_then(|c| parse_iso_ms(&c[1]));
        let duration = DATERANGE_DUR_RE
            .captures(body)
            .and_then(|c| c[1].parse::<f64>().ok())
            .or_else(|| {
                DATERANGE_PLANNED_RE
                    .captures(body)
                    .and_then(|c| c[1].parse::<f64>().ok())
            });
        let position = DATERANGE_POS_RE
            .captures(body)
            .and_then(|c| c[1].parse::<u32>().ok());
        let length = DATERANGE_LEN_RE
            .captures(body)
            .and_then(|c| c[1].parse::<u32>().ok());
        let roll = DATERANGE_ROLL_RE.captures(body).and_then(|c| {
            let r = c[1].to_ascii_lowercase();
            if r.contains("pre") {
                Some("preroll".to_string())
            } else if r.contains("mid") {
                Some("midroll".to_string())
            } else {
                None
            }
        });
        if roll.is_some() && current_roll.is_none() {
            current_roll = roll.clone();
        }
        let has_timing_or_pod = duration.is_some() || length.is_some() || position.is_some();
        if !is_stitched && current_is_stitched && !has_timing_or_pod {
            continue;
        }
        let prefer = if current_id.is_none() {
            true
        } else if is_stitched && !current_is_stitched {
            true
        } else if !is_stitched && current_is_stitched {
            false
        } else if let Some(s) = start {
            if current_start.map_or(true, |cs| s > cs) {
                has_timing_or_pod || current_duration.is_none()
            } else if current_start == Some(s) && current_duration.is_none() && duration.is_some() {
                true
            } else {
                false
            }
        } else {
            false
        };
        if prefer {
            current_id = Some(
                DATERANGE_ID_RE
                    .captures(body)
                    .map(|c| c[1].to_string())
                    .unwrap_or_else(|| tag.to_string()),
            );
            current_is_stitched = is_stitched;
            if start.is_some() {
                current_start = start;
            }
            if duration.is_some() {
                current_duration = duration;
            }
            if position.is_some() {
                current_position = position;
            }
            if length.is_some() {
                current_length = length;
            }
            if roll.is_some() {
                current_roll = roll;
            }
        }
    }

    let id = current_id?;
    let position = current_position.map(|p| p + 1).unwrap_or(0);
    let length = current_length.filter(|&l| l > 0).unwrap_or(0);
    let times = match (current_start, current_duration) {
        (Some(start), Some(dur)) if dur > 0.0 => {
            let entry = *ad_times_cache.entry(id.clone()).or_insert_with(|| {
                let elapsed = live_edge_ms
                    .map(|le| ((le - start) as f64 / 1000.0).clamp(0.0, dur))
                    .unwrap_or(0.0);
                let end = now_wall_ms + ((dur - elapsed) * 1000.0) as i64;
                (end - (dur * 1000.0) as i64, end)
            });
            Some(entry)
        }
        _ => None,
    };

    Some(ParsedAdPod {
        id,
        roll_type: current_roll,
        position,
        length,
        start_wall_ms: times.map(|t| t.0),
        end_wall_ms: times.map(|t| t.1),
    })
}

/// Keeps only the latest `max_segments` segments on growing live VOD playlists (for Multi-Stream/PiP).
pub fn apply_sliding_window(playlist_text: &str, max_segments: usize) -> String {
    let mut header = Vec::new();
    let mut seg_blocks: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut media_seq: u64 = 0;
    let mut saw_seg = false;

    for line in playlist_text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_seq = rest.trim().parse().unwrap_or(0);
            continue;
        }
        if !saw_seg
            && !trimmed.starts_with("#EXTINF:")
            && !trimmed.starts_with("#EXT-X-PROGRAM-DATE-TIME:")
            && !trimmed.starts_with("#EXT-X-DISCONTINUITY")
        {
            header.push(line);
            continue;
        }
        saw_seg = true;
        current.push(line);
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            seg_blocks.push(std::mem::take(&mut current));
        }
    }

    if seg_blocks.len() <= max_segments {
        return playlist_text.to_string();
    }
    let drop_count = seg_blocks.len() - max_segments;
    let kept = &seg_blocks[drop_count..];

    let mut out = String::new();
    for h in header {
        out.push_str(h);
        out.push('\n');
    }
    out.push_str(&format!(
        "#EXT-X-MEDIA-SEQUENCE:{}\n",
        media_seq + drop_count as u64
    ));
    for blk in kept {
        for l in blk {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

fn split_attributes_respecting_quotes(input: &str) -> Vec<String> {
    let mut res = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for ch in input.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        }
        if ch == ',' && !in_quotes {
            res.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        res.push(cur);
    }
    res
}

fn parse_resolution(line: &str) -> (u32, u32) {
    let Some(idx) = line.find("RESOLUTION=") else {
        return (0, 0);
    };
    let rest = &line[idx + 11..];
    let token = rest.split(',').next().unwrap_or("");
    let mut parts = token.split('x');
    let w = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let h = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (w, h)
}

fn parse_u64_attr(line: &str, key: &str) -> u64 {
    let Some(idx) = line.find(key) else { return 0 };
    line[idx + key.len()..]
        .split(',')
        .next()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn parse_f64_attr(line: &str, key: &str) -> f64 {
    let Some(idx) = line.find(key) else { return 0.0 };
    line[idx + key.len()..]
        .split(',')
        .next()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0.0)
}

fn parse_quoted_attr(line: &str, key: &str) -> String {
    let Some(idx) = line.find(key) else {
        return String::new();
    };
    let rest = &line[idx + key.len()..];
    if let Some(after_q) = rest.strip_prefix('"') {
        after_q.split('"').next().unwrap_or("").to_string()
    } else {
        rest.split(',').next().unwrap_or("").to_string()
    }
}

/// Exact port of XtraPlus Android `ExoPlayerService.KNOWN_AD_BRANDS` (`ExoPlayerService.kt:6214-6218`).
const KNOWN_AD_BRANDS: &[&str] = &[
    "amazon",
    "adform",
    "dcm",
    "doubleclick",
    "freewheel",
    "innovid",
    "extremereach",
    "sizmek",
    "twitch",
    "google",
    "spotx",
    "magnite",
    "pubmatic",
    "xandr",
    "springserve",
    "flashtalking",
    "jivox",
    "celtra",
    "vast",
];

/// Exact port of XtraPlus Android 1.4.23 `ExoPlayerService.isPlaylistStreamSourceNonLive`:
/// Returns `true` when the latest `X-TV-TWITCH-STREAM-SOURCE` tag marks the playlist as non-live
/// (e.g. Twitch's purple "Commercial break in progress" `slate` or `ad` stream), while ignoring stale
/// earlier non-live tags once a newer `X-TV-TWITCH-STREAM-SOURCE="live"` tag appears.
pub fn is_playlist_stream_source_non_live(playlist_text: &str) -> bool {
    let mut non_live = false;
    for raw in playlist_text.lines() {
        let trimmed = raw.trim();
        if trimmed
            .to_ascii_lowercase()
            .contains("x-tv-twitch-stream-source")
        {
            let lower = trimmed.to_ascii_lowercase();
            let is_live = lower.contains("x-tv-twitch-stream-source=\"live\"")
                || lower.contains("x-tv-twitch-stream-source=live");
            non_live = !is_live;
        }
    }
    non_live
}

/// Exact port of XtraPlus Android 1.4.23 `ExoPlayerService.isAdSegmentMeta`:
/// classifies stitched URLs, 19 ad brands, `slate` titles, non-live `stream_source_not_live` playlists,
/// and open or bounded ad DATERANGE windows.
pub fn is_classic_swap_ad_segment(
    segment_title: &str,
    segment_url: &str,
    segment_start_ms: Option<i64>,
    ad_ranges: &[(i64, Option<i64>)],
    stream_source_not_live: bool,
) -> bool {
    let url = segment_url.to_ascii_lowercase();
    if url.contains("/stitched/") || url.contains("stitched-ad") || url.contains("twitch-stitched-ad") {
        return true;
    }
    let raw_title = segment_title.trim();
    let is_explicit_live_title = raw_title.eq_ignore_ascii_case("live");
    if !raw_title.is_empty() && !is_explicit_live_title {
        let lower_title = raw_title.to_ascii_lowercase();
        let prefix = lower_title.split('|').next().unwrap_or("").trim();
        if KNOWN_AD_BRANDS.contains(&prefix)
            || (lower_title.contains('|') && !prefix.starts_with("live"))
            || lower_title.contains("stitched")
            || lower_title.contains("commercial")
            || lower_title.contains("preroll")
            || lower_title.contains("midroll")
            || lower_title.contains("slate")
        {
            return true;
        }
    }
    if stream_source_not_live && !is_explicit_live_title {
        return true;
    }
    if let Some(start_ms) = segment_start_ms {
        for &(range_start, range_end) in ad_ranges {
            if let Some(end_ms) = range_end {
                if start_ms >= range_start && start_ms < end_ms {
                    return true;
                }
            } else if !is_explicit_live_title && start_ms >= range_start {
                return true;
            }
        }
    }
    false
}

/// Parses both bounded and open (`end = None`) ad DATERANGE windows exactly like
/// XtraPlus Android `ExoPlayerService.isAdSegment` (`ExoPlayerService.kt:2996-3012`).
fn parse_classic_swap_ad_daterange(trimmed: &str) -> Option<(i64, Option<i64>)> {
    let body = trimmed.strip_prefix("#EXT-X-DATERANGE:")?;
    let attrs = split_attributes_respecting_quotes(body);
    let mut id_val = String::new();
    let mut class_val = String::new();
    let mut has_twitch_ad_attr = false;
    let mut start_ms: Option<i64> = None;
    let mut end_ms: Option<i64> = None;
    let mut dur_sec: Option<f64> = None;
    let mut planned_sec: Option<f64> = None;
    for attr in attrs {
        let Some((k, v)) = attr.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_uppercase();
        let val = v.trim().trim_matches('"');
        if key.starts_with("X-TV-TWITCH-AD-") {
            has_twitch_ad_attr = true;
        }
        match key.as_str() {
            "ID" => id_val = val.to_string(),
            "CLASS" => class_val = val.to_string(),
            "START-DATE" => start_ms = parse_iso_ms(val),
            "END-DATE" => end_ms = parse_iso_ms(val),
            "DURATION" => dur_sec = val.parse::<f64>().ok(),
            "PLANNED-DURATION" => planned_sec = val.parse::<f64>().ok(),
            _ => {}
        }
    }
    let id_l = id_val.to_ascii_lowercase();
    let is_ad_range = id_l.starts_with("stitched-ad-")
        || id_l.starts_with("ad-")
        || id_l.starts_with("preroll-")
        || id_l.starts_with("midroll-")
        || class_val.eq_ignore_ascii_case("twitch-stitched-ad")
        || has_twitch_ad_attr;
    if !is_ad_range {
        return None;
    }
    let start = start_ms?;
    let end = end_ms
        .or_else(|| {
            dur_sec
                .filter(|&d| d > 0.0)
                .map(|d| start + (d * 1000.0).round() as i64)
        })
        .or_else(|| {
            planned_sec
                .filter(|&d| d > 0.0)
                .map(|d| start + (d * 1000.0).round() as i64)
        });
    Some((start, end))
}

/// Exact port of XtraPlus Android `ExoPlayerService.onTimelineChanged` (`secondaryPlayer`, lines 3096-3102)
/// + `HlsPlaylistParser.java:1596` (appending `#EXT-X-TWITCH-PREFETCH` as 2s segments at live edge):
/// - `check_all_segments == true` (first check): returns true if ANY segment (or prefetch) is an ad.
/// - `check_all_segments == false` (subsequent refreshes): returns true if the LAST segment (live edge / prefetch) is an ad.
pub fn classic_swap_playlist_has_ad(
    base_url: &str,
    playlist_text: &str,
    check_all_segments: bool,
) -> bool {
    let lines: Vec<&str> = playlist_text.lines().collect();
    let stream_source_not_live = is_playlist_stream_source_non_live(playlist_text);
    let mut ad_ranges: Vec<(i64, Option<i64>)> = Vec::with_capacity(4);
    for raw in &lines {
        let trimmed = raw.trim();
        if trimmed.starts_with("#EXT-X-DATERANGE:") {
            if let Some(w) = parse_classic_swap_ad_daterange(trimmed) {
                ad_ranges.push(w);
            }
        }
    }

    let mut cur_title = String::new();
    let mut cur_dur_ms: f64 = 2000.0;
    let mut cur_pdt_ms: Option<i64> = None;
    let mut last_pdt_ms: Option<i64> = None;
    let mut elapsed_since_pdt_ms: f64 = 0.0;
    let mut last_segment_is_ad = false;
    let mut saw_any_segment = false;

    for raw in &lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(pref_uri_raw) = trimmed.strip_prefix("#EXT-X-TWITCH-PREFETCH:") {
            let pref_uri = pref_uri_raw.trim();
            if !pref_uri.is_empty() {
                let abs = resolve_url(base_url, pref_uri);
                let seg_pdt = last_pdt_ms.map(|b| b + elapsed_since_pdt_ms.round() as i64);
                elapsed_since_pdt_ms += 2000.0;
                let is_ad = is_classic_swap_ad_segment(
                    "",
                    &abs,
                    seg_pdt,
                    &ad_ranges,
                    stream_source_not_live,
                );
                saw_any_segment = true;
                last_segment_is_ad = is_ad;
                if check_all_segments && is_ad {
                    return true;
                }
            }
            continue;
        }
        if trimmed.starts_with('#') {
            if let Some(after) = trimmed.strip_prefix("#EXTINF:") {
                if let Some((d, t)) = after.split_once(',') {
                    cur_dur_ms = d
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|&v| v > 0.0)
                        .unwrap_or(2.0)
                        * 1000.0;
                    cur_title = t.trim().to_string();
                } else {
                    cur_dur_ms = after
                        .trim()
                        .parse::<f64>()
                        .ok()
                        .filter(|&v| v > 0.0)
                        .unwrap_or(2.0)
                        * 1000.0;
                    cur_title.clear();
                }
            } else if let Some(iso) = trimmed.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                if let Some(ms) = parse_iso_ms(iso.trim()) {
                    cur_pdt_ms = Some(ms);
                    last_pdt_ms = Some(ms);
                    elapsed_since_pdt_ms = 0.0;
                }
            }
            continue;
        }

        // Media segment URI line
        let abs = resolve_url(base_url, trimmed);
        let seg_pdt =
            cur_pdt_ms.or_else(|| last_pdt_ms.map(|b| b + elapsed_since_pdt_ms.round() as i64));
        elapsed_since_pdt_ms += cur_dur_ms;
        let is_ad = is_classic_swap_ad_segment(
            &cur_title,
            &abs,
            seg_pdt,
            &ad_ranges,
            stream_source_not_live,
        );
        saw_any_segment = true;
        last_segment_is_ad = is_ad;
        cur_title.clear();
        cur_dur_ms = 2000.0;
        cur_pdt_ms = None;
        if check_all_segments && is_ad {
            return true;
        }
    }

    saw_any_segment && last_segment_is_ad
}

/// Exact Rust port of XtraPlus Android `ExoPlayerService.pickClassicSwapVariantUrl`:
/// Picks the best playable landscape video variant (ignoring portrait and `audio_only` renditions),
/// respecting `max_height` when a manual cap is provided (falling back to the lowest available
/// variant if all variants exceed `max_height`), or returning a synthetic variant pointing directly
/// to `master_url` if `master_text` is already a playable media playlist.
pub fn pick_classic_swap_variant(
    master_url: &str,
    master_text: &str,
    max_height: Option<u32>,
) -> Option<(String, MasterVariant)> {
    if !master_text.contains("#EXT-X-STREAM-INF:") {
        if master_text.contains("#EXTINF:") {
            let direct = MasterVariant {
                url: master_url.to_string(),
                width: 0,
                height: 0,
                bandwidth: 0,
                frame_rate: 0.0,
                codecs: String::new(),
            };
            return Some((master_text.to_string(), direct));
        }
        return None;
    }

    let (filtered, variants) = filter_master_portrait_and_variants(master_url, master_text);
    let mut video_variants: Vec<&MasterVariant> =
        variants.iter().filter(|v| v.height > 0).collect();
    if video_variants.is_empty() {
        video_variants = variants
            .iter()
            .filter(|v| !v.video_codec_family().is_empty())
            .collect();
    }
    if video_variants.is_empty() {
        return None;
    }

    let cmp_best = |a: &&MasterVariant, b: &&MasterVariant| {
        a.height
            .cmp(&b.height)
            .then_with(|| {
                ((a.frame_rate * 10.0).round() as u32)
                    .cmp(&((b.frame_rate * 10.0).round() as u32))
            })
            .then_with(|| a.bandwidth.cmp(&b.bandwidth))
    };

    let chosen = match max_height.filter(|&h| h > 0) {
        Some(cap) => {
            let capped: Vec<&MasterVariant> =
                video_variants.iter().copied().filter(|v| v.height <= cap).collect();
            if !capped.is_empty() {
                capped.into_iter().max_by(cmp_best)
            } else {
                video_variants.into_iter().min_by(|a, b| {
                    a.height
                        .cmp(&b.height)
                        .then_with(|| {
                            ((b.frame_rate * 10.0).round() as u32)
                                .cmp(&((a.frame_rate * 10.0).round() as u32))
                        })
                        .then_with(|| b.bandwidth.cmp(&a.bandwidth))
                })
            }
        }
        None => video_variants.into_iter().max_by(cmp_best),
    }?;

    Some((filtered, chosen.clone()))
}

/// Exact Rust port of XtraPlus Android 1.4.23 `ExoPlayerService.inspectBackupMediaPlaylistCleanReason`:
/// Returns `None` when clean, or a compact diagnostic reason string (`empty_text`, `no_segments`,
/// `verdict=... segs=... adSegs=... lastIsAd=... prefetchAds=... titles=[...]`, or `unboundedAdRange`).
pub fn inspect_backup_media_playlist_clean_reason(
    media_url: &str,
    media_text: &str,
) -> Option<String> {
    if media_text.trim().is_empty() {
        return Some("empty_text".to_string());
    }
    let parsed = parse_media_playlist(media_url, media_text);
    if parsed.segments.is_empty() {
        return Some("no_segments".to_string());
    }
    if parsed.verdict != PlaylistVerdict::Clean || parsed.prefetch_ad_count > 0 {
        let ad_segs = parsed
            .segments
            .iter()
            .filter(|s| s.class == SegmentClass::Ad)
            .count();
        let last_is_ad = parsed
            .segments
            .last()
            .map(|s| s.class == SegmentClass::Ad)
            .unwrap_or(false);
        let mut distinct_titles: Vec<&str> = Vec::new();
        for seg in &parsed.segments {
            let t = seg.title.trim();
            if !t.is_empty() && !distinct_titles.contains(&t) {
                distinct_titles.push(t);
                if distinct_titles.len() >= 3 {
                    break;
                }
            }
        }
        let verdict_lbl = match parsed.verdict {
            PlaylistVerdict::Clean => "CLEAN",
            PlaylistVerdict::PartialAd => "PARTIAL_AD",
            PlaylistVerdict::FullAd => "FULL_AD",
            PlaylistVerdict::Empty => "EMPTY",
            PlaylistVerdict::Master => "MASTER",
        };
        return Some(format!(
            "verdict={verdict_lbl} segs={} adSegs={ad_segs} lastIsAd={last_is_ad} prefetchAds={} titles=[{}]",
            parsed.segments.len(),
            parsed.prefetch_ad_count,
            distinct_titles.join(",")
        ));
    }
    let has_unbounded_ad_range = media_text.lines().any(|raw| {
        let t = raw.trim();
        if !t.starts_with("#EXT-X-DATERANGE:") {
            return false;
        }
        let lower = t.to_ascii_lowercase();
        let is_ad = lower.contains("stitched-ad")
            || lower.contains("twitch-stitched-ad")
            || lower.contains("x-tv-twitch-ad-");
        let has_bound = lower.contains("end-date=")
            || lower.contains("duration=")
            || lower.contains("planned-duration=");
        is_ad && !has_bound
    });
    if has_unbounded_ad_range {
        Some("unboundedAdRange".to_string())
    } else {
        None
    }
}

/// Exact Rust port of XtraPlus Android 1.4.23 `ExoPlayerService.isBackupMediaPlaylistClean`:
/// Verifies in the background that a candidate media playlist contains playable live segments
/// and zero ad segments (including stitched ads, brand titles, slate/purple screens, ad date-range
/// windows, prefetch ads, and open-ended/unbounded ad `EXT-X-DATERANGE` tags).
pub fn is_backup_media_playlist_clean(media_url: &str, media_text: &str) -> bool {
    inspect_backup_media_playlist_clean_reason(media_url, media_text).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_stitched_ads_and_filters_portrait() {
        let master = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,FRAME-RATE=60.000,CODECS=\"avc1.64002A\"\n\
https://cdn.example/1080p60.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=720x1280,FRAME-RATE=60.000,CODECS=\"avc1.640020\"\n\
https://cdn.example/portrait.m3u8\n";
        let (filtered, variants) =
            filter_master_portrait_and_variants("https://usher.ttvnw.net/master.m3u8", master);
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].label(), "1080p60");
        assert_eq!(variants[0].video_codec_family(), "avc1");
        assert!(!filtered.contains("portrait.m3u8"));

        let media = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:100\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-07T08:00:00.000Z\n\
#EXT-X-DATERANGE:ID=\"stitched-ad-123\",CLASS=\"twitch-stitched-ad\",START-DATE=\"2026-12-07T08:00:00.000Z\",DURATION=30.0,X-TV-TWITCH-AD-POD-POSITION=\"0\",X-TV-TWITCH-AD-POD-LENGTH=\"2\",X-TV-TWITCH-AD-ROLL-TYPE=\"MIDROLL\"\n\
#EXTINF:2.000,Amazon|abcd1234\n\
https://cdn.example/ad_1.ts\n";
        let parsed = parse_media_playlist("https://cdn.example/1080p60.m3u8", media);
        assert!(parsed.any_ad);
        assert!(parsed.has_active_ad_at_live_edge);
        assert_eq!(parsed.verdict, PlaylistVerdict::FullAd);
        assert_eq!(parsed.segments[0].class, SegmentClass::Ad);

        let mut cache = HashMap::new();
        let pod = parse_ad_pod_metadata(media, Some(parse_iso_ms("2026-12-07T08:00:05.000Z").unwrap()), 1_700_000_000_000, &mut cache).unwrap();
        assert_eq!(pod.position, 1);
        assert_eq!(pod.length, 2);
        assert_eq!(pod.roll_type.as_deref(), Some("midroll"));
    }

    #[test]
    fn extracts_pure_audio_only_master_without_video_tags() {
        let master = "#EXTM3U\n\
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"1080p60\",NAME=\"1080p60 (source)\",AUTOSELECT=YES,DEFAULT=YES\n\
#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,FRAME-RATE=60.000,CODECS=\"avc1.64002A,mp4a.40.2\",VIDEO=\"1080p60\"\n\
https://cdn.example/1080p60.m3u8\n\
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"audio_only\",NAME=\"audio_only\",AUTOSELECT=NO,DEFAULT=NO\n\
#EXT-X-STREAM-INF:BANDWIDTH=183000,CODECS=\"mp4a.40.2\",VIDEO=\"audio_only\"\n\
https://cdn.example/audio_only.m3u8\n";
        let (audio_master, vars) =
            extract_audio_only_master("https://usher.ttvnw.net/master.m3u8", master).unwrap();
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].height, 0);
        assert_eq!(vars[0].label(), "Audio");
        assert_eq!(vars[0].codecs, "mp4a.40.2");
        assert!(audio_master.contains("CODECS=\"mp4a.40.2\""));
        assert!(!audio_master.contains("VIDEO=\"audio_only\""));
        assert!(!audio_master.contains("RESOLUTION="));
        assert!(audio_master.contains("https://cdn.example/audio_only.m3u8"));
    }

    #[test]
    fn promotes_clean_twitch_prefetches_and_blocks_ad_prefetches() {
        let clean = "#EXTM3U\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:200\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,live\n\
https://edge.hls.ttvnw.net/v1/segment/SEG_200.ts\n\
#EXT-X-TWITCH-PREFETCH:https://edge.hls.ttvnw.net/v1/segment/SEG_201.ts\n\
#EXT-X-TWITCH-PREFETCH:https://edge.hls.ttvnw.net/v1/segment/SEG_202.ts\n";
        let parsed = parse_media_playlist("https://edge.hls.ttvnw.net/1080p60.m3u8", clean);
        assert_eq!(parsed.verdict, PlaylistVerdict::Clean);
        assert!(!parsed.has_prefetch_ad());
        let (rewritten, count) =
            promote_clean_twitch_prefetches("https://edge.hls.ttvnw.net/1080p60.m3u8", clean, &parsed);
        assert_eq!(count, 2);
        assert!(rewritten.contains("#EXT-X-TARGETDURATION:2\n"));
        assert!(!rewritten.contains("#EXT-X-TARGETDURATION:6"));
        assert!(!rewritten.contains("#EXT-X-TWITCH-PREFETCH:"));
        assert!(rewritten.contains("#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:02.000Z\n#EXTINF:2.000,live\nhttps://edge.hls.ttvnw.net/v1/segment/SEG_201.ts"));
        assert!(rewritten.contains("#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:04.000Z\n#EXTINF:2.000,live\nhttps://edge.hls.ttvnw.net/v1/segment/SEG_202.ts"));

        // CMAF multi-moof fMP4 (1440p60 HEVC/AV1 with #EXT-X-MAP / .m4s) also promotes 2 clean prefetches
        // so hls.js >= 1.7.5 streams Prefetch #2 progressively with a flat buffer curve and zero stalls!
        let fmp4 = "#EXTM3U\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:200\n\
#EXT-X-MAP:URI=\"https://edge.hls.ttvnw.net/v1/segment/init.mp4\"\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,live\n\
https://edge.hls.ttvnw.net/v1/segment/SEG_200.m4s\n\
#EXT-X-TWITCH-PREFETCH:https://edge.hls.ttvnw.net/v1/segment/SEG_201.m4s\n\
#EXT-X-TWITCH-PREFETCH:https://edge.hls.ttvnw.net/v1/segment/SEG_202.m4s\n";
        let parsed_fmp4 = parse_media_playlist("https://edge.hls.ttvnw.net/1440p60.m3u8", fmp4);
        let (rewritten_fmp4, count_fmp4) =
            promote_clean_twitch_prefetches("https://edge.hls.ttvnw.net/1440p60.m3u8", fmp4, &parsed_fmp4);
        assert_eq!(count_fmp4, 2);
        assert!(rewritten_fmp4.contains("#EXT-X-TARGETDURATION:2\n"));
        assert!(rewritten_fmp4.contains("#EXTINF:2.000,live\nhttps://edge.hls.ttvnw.net/v1/segment/SEG_201.m4s"));
        assert!(rewritten_fmp4.contains("#EXTINF:2.000,live\nhttps://edge.hls.ttvnw.net/v1/segment/SEG_202.m4s"));

        // Ad prefetch must NEVER be promoted!
        let ad_pref = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:200\n\
#EXT-X-PROGRAM-DATE-TIME:2026-12-10T12:00:00.000Z\n\
#EXTINF:2.000,live\n\
https://edge.hls.ttvnw.net/v1/segment/SEG_200.ts\n\
#EXT-X-TWITCH-PREFETCH:https://edge.hls.ttvnw.net/stitched/AD_201.ts\n";
        let parsed_ad = parse_media_playlist("https://edge.hls.ttvnw.net/1080p60.m3u8", ad_pref);
        assert!(parsed_ad.has_prefetch_ad());
        let (not_promoted, count_ad) =
            promote_clean_twitch_prefetches("https://edge.hls.ttvnw.net/1080p60.m3u8", ad_pref, &parsed_ad);
        assert_eq!(count_ad, 0);
        assert!(not_promoted.contains("#EXT-X-TWITCH-PREFETCH:"));

        let with_info = "#EXTM3U\n#EXT-X-TWITCH-INFO:NODE=\"video-edge-abc\",SERVER-TIME=\"1796912942.500\",USER-COUNTRY=\"FR\"\n";
        assert_eq!(parse_twitch_server_time_ms(with_info), Some(1_796_912_942_500));
        let with_unquoted = "#EXTM3U\n#EXT-X-TWITCH-INFO:SERVER-TIME=1796912943.250\n";
        assert_eq!(parse_twitch_server_time_ms(with_unquoted), Some(1_796_912_943_250));
        // Must ignore frozen playlist-creation X-SERVER-TIME so clock offset never drifts backwards!
        let with_frozen_daterange = "#EXTM3U\n#EXT-X-DATERANGE:ID=\"playlist-creation-1796913933\",CLASS=\"timestamp\",START-DATE=\"2026-12-10T14:45:33.062Z\",END-ON-NEXT=YES,X-SERVER-TIME=\"1796913933.06\"\n";
        assert_eq!(parse_twitch_server_time_ms(with_frozen_daterange), None);
    }

    #[test]
    fn stabilize_media_sequence_urls_prevents_twitch_prefetch_path_rotation_mismatch() {
        let v_url = "https://edge.hls.ttvnw.net/test-stabilize-1440p60.m3u8";
        let poll1 = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:100\n\
#EXTINF:2.000,live\n\
https://cdn.ttvnw.net/v1/segment/CpAD_100.mp4\n\
#EXTINF:2.000,live\n\
https://cdn.ttvnw.net/v1/segment/CvgC_PREFETCH_101.mp4\n";
        let out1 = stabilize_media_sequence_urls(v_url, poll1);
        assert!(out1.contains("CvgC_PREFETCH_101.mp4"));

        // Poll 2: sn=101 graduated from PREFETCH to finalized EXTINF with a rotated CloudFront path token
        let poll2 = "#EXTM3U\n\
#EXT-X-TARGETDURATION:2\n\
#EXT-X-MEDIA-SEQUENCE:101\n\
#EXTINF:2.000,live\n\
https://cdn.ttvnw.net/v1/segment/CpAD_ROTATED_101.mp4\n\
#EXTINF:2.000,live\n\
https://cdn.ttvnw.net/v1/segment/CvgC_PREFETCH_102.mp4\n";
        let out2 = stabilize_media_sequence_urls(v_url, poll2);
        assert!(out2.contains("CvgC_PREFETCH_101.mp4"));
        assert!(!out2.contains("CpAD_ROTATED_101.mp4"));
        assert!(out2.contains("CvgC_PREFETCH_102.mp4"));
        assert_eq!(
            lookup_stabilized_sn_url(v_url, 101).as_deref(),
            Some("https://cdn.ttvnw.net/v1/segment/CvgC_PREFETCH_101.mp4")
        );
    }

    #[test]
    fn classic_swap_ad_detection_matches_android_is_ad_segment_meta() {
        let open_range = vec![(10_000i64, None)];
        assert!(is_classic_swap_ad_segment("", "https://edge/seg.ts", Some(12_000), &open_range, false));
        assert!(!is_classic_swap_ad_segment("live", "https://edge/seg.ts", Some(14_000), &open_range, false));

        let bounded = vec![(10_000i64, Some(20_000))];
        assert!(is_classic_swap_ad_segment("live", "https://edge/seg.ts", Some(15_000), &bounded, false));
        assert!(!is_classic_swap_ad_segment("live", "https://edge/seg.ts", Some(20_000), &bounded, false));

        // Android 1.4.23 purple screen (`slate` / `X-TV-TWITCH-STREAM-SOURCE`) detection
        assert!(is_playlist_stream_source_non_live(
            "#EXT-X-VERSION:3\n#EXT-X-DATERANGE:ID=\"twitch-stream-source\",CLASS=\"twitch-stream-source\",X-TV-TWITCH-STREAM-SOURCE=\"slate\"\n"
        ));
        assert!(!is_playlist_stream_source_non_live(
            "#EXT-X-DATERANGE:ID=\"s1\",X-TV-TWITCH-STREAM-SOURCE=\"slate\"\n#EXT-X-DATERANGE:ID=\"s2\",X-TV-TWITCH-STREAM-SOURCE=\"live\"\n"
        ));
        assert!(is_classic_swap_ad_segment("", "https://edge/seg_slate.ts", Some(1_000), &[], true));
        assert!(!is_classic_swap_ad_segment("live", "https://edge/seg_live.ts", Some(1_000), &[], true));
        assert!(is_classic_swap_ad_segment("Twitch Slate", "https://edge/seg_001.ts", Some(1_000), &[], false));

        let slate_pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-DATERANGE:ID=\"twitch-stream-source\",X-TV-TWITCH-STREAM-SOURCE=\"slate\"\n#EXTINF:2.000,\nhttps://edge.hls.ttvnw.net/v1/segment/slate.ts\n";
        assert!(classic_swap_playlist_has_ad("https://edge.hls.ttvnw.net/p.m3u8", slate_pl, false));

        let clean_pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-PROGRAM-DATE-TIME:2026-12-10T17:32:00.000Z\n#EXTINF:2.000,live\nhttps://edge.hls.ttvnw.net/v1/segment/a.ts\n";
        assert!(!classic_swap_playlist_has_ad("https://edge.hls.ttvnw.net/p.m3u8", clean_pl, true));
        assert!(!classic_swap_playlist_has_ad("https://edge.hls.ttvnw.net/p.m3u8", clean_pl, false));

        // First segment ad, last segment live -> first check true, ongoing live-edge check false
        let partial_pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-PROGRAM-DATE-TIME:2026-12-10T17:32:00.000Z\n#EXTINF:2.000,Amazon|9999\nhttps://edge.hls.ttvnw.net/v1/segment/ad.ts\n#EXTINF:2.000,live\nhttps://edge.hls.ttvnw.net/v1/segment/live.ts\n";
        assert!(classic_swap_playlist_has_ad("https://edge.hls.ttvnw.net/p.m3u8", partial_pl, true));
        assert!(!classic_swap_playlist_has_ad("https://edge.hls.ttvnw.net/p.m3u8", partial_pl, false));
    }

    #[test]
    fn pick_classic_swap_variant_respects_cap_and_ignores_portrait_and_audio_only() {
        let master_url = "https://usher.ttvnw.net/api/v2/channel/hls/test.m3u8";
        let master_text = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=VIDEO,GROUP-ID=\"audio_only\",NAME=\"audio_only\"
#EXT-X-STREAM-INF:BANDWIDTH=128000,CODECS=\"mp4a.40.2\",VIDEO=\"audio_only\"
https://edge.ttvnw.net/audio_only.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=1080x1920,CODECS=\"avc1.64002A,mp4a.40.2\",FRAME-RATE=60.000
https://edge.ttvnw.net/portrait_1080x1920.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3200000,RESOLUTION=1280x720,CODECS=\"avc1.4D401F,mp4a.40.2\",FRAME-RATE=60.000
https://edge.ttvnw.net/720p60.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=6500000,RESOLUTION=1920x1080,CODECS=\"avc1.64002A,mp4a.40.2\",FRAME-RATE=60.000
https://edge.ttvnw.net/1080p60.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=9200000,RESOLUTION=2560x1440,CODECS=\"hvc1.1.6.L123.B0,mp4a.40.2\",FRAME-RATE=60.000
https://edge.ttvnw.net/1440p60_hevc.m3u8
";
        assert_eq!(
            pick_classic_swap_variant(master_url, master_text, None).unwrap().1.url,
            "https://edge.ttvnw.net/1440p60_hevc.m3u8"
        );
        assert_eq!(
            pick_classic_swap_variant(master_url, master_text, Some(720)).unwrap().1.url,
            "https://edge.ttvnw.net/720p60.m3u8"
        );
        assert_eq!(
            pick_classic_swap_variant(master_url, master_text, Some(480)).unwrap().1.url,
            "https://edge.ttvnw.net/720p60.m3u8"
        );
    }

    #[test]
    fn is_backup_media_playlist_clean_rejects_ads_prefetch_unbounded_daterange_and_empty() {
        let url = "https://video-weaver.cdg02.hls.ttvnw.net/v1/playlist/test.m3u8";
        let clean = "\
#EXTM3U
#EXT-X-VERSION:3
#EXT-X-TARGETDURATION:2
#EXT-X-MEDIA-SEQUENCE:100
#EXT-X-PROGRAM-DATE-TIME:2026-12-11T18:00:00.000Z
#EXTINF:2.000,live
https://video-edge-abc.cdg02.abs.hls.ttvnw.net/v1/segment/seg1.ts
#EXT-X-TWITCH-PREFETCH:https://video-edge-abc.cdg02.abs.hls.ttvnw.net/v1/segment/seg3.ts
";
        assert!(inspect_backup_media_playlist_clean_reason(url, clean).is_none());
        assert!(is_backup_media_playlist_clean(url, clean));

        let with_stitched = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.000,Amazon|998877\nhttps://video-edge-abc.cdg02.abs.hls.ttvnw.net/v1/segment/stitched/ad1.ts\n#EXTINF:2.000,Amazon|998877\nhttps://video-edge-abc.cdg02.abs.hls.ttvnw.net/v1/segment/stitched/ad2.ts\n";
        let reason = inspect_backup_media_playlist_clean_reason(url, with_stitched).unwrap();
        assert!(reason.contains("verdict=FULL_AD"));
        assert!(reason.contains("adSegs=2"));
        assert!(reason.contains("lastIsAd=true"));
        assert!(reason.contains("Amazon|998877"));
        assert!(!is_backup_media_playlist_clean(url, with_stitched));

        let with_prefetch_ad = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-PROGRAM-DATE-TIME:2026-12-11T18:00:00.000Z\n#EXTINF:2.000,live\nhttps://video-edge-abc.cdg02.abs.hls.ttvnw.net/v1/segment/seg1.ts\n#EXT-X-TWITCH-PREFETCH:https://video-edge-abc.cdg02.abs.hls.ttvnw.net/stitched/ad_next.ts\n";
        assert!(!is_backup_media_playlist_clean(url, with_prefetch_ad));

        let with_open_daterange = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-DATERANGE:ID=\"stitched-ad-99\",CLASS=\"twitch-stitched-ad\",START-DATE=\"2026-12-11T18:00:00.000Z\"\n#EXTINF:2.000,live\nhttps://video-edge-abc.cdg02.abs.hls.ttvnw.net/v1/segment/seg1.ts\n";
        assert_eq!(
            inspect_backup_media_playlist_clean_reason(url, with_open_daterange).as_deref(),
            Some("unboundedAdRange")
        );
        assert!(!is_backup_media_playlist_clean(url, with_open_daterange));

        assert_eq!(
            inspect_backup_media_playlist_clean_reason(url, "   ").as_deref(),
            Some("empty_text")
        );
        assert_eq!(
            inspect_backup_media_playlist_clean_reason(url, "#EXTM3U\n#EXT-X-TARGETDURATION:2").as_deref(),
            Some("no_segments")
        );
        assert!(!is_backup_media_playlist_clean(url, "#EXTM3U\n#EXT-X-TARGETDURATION:2"));
    }
}
