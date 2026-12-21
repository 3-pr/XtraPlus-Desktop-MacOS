use once_cell::sync::Lazy;
use parking_lot::RwLock;
use regex::Regex;
use reqwest::Client;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use xtra_core::VodAudioState;

use crate::m3u8::resolve_url;

static DMCA_SEG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^(.*/)?(\d+)-(muted|unmuted)\.(mp4|m4s|ts)(\?.*)?$").unwrap());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMode {
    Unmuted,
    Plain,
    Muted,
}

pub struct VodAudioSession {
    cache: RwLock<HashMap<String, RecoveryMode>>,
}

impl VodAudioSession {
    pub fn new() -> Self {
        Self {
            cache: RwLock::new(HashMap::new()),
        }
    }
}

struct MutedSeg {
    line_idx: usize,
    prefix: String,
    number: String,
    ext: String,
    query: String,
    originally_unmuted: bool,
    start_ms: u64,
    end_ms: u64,
}

impl MutedSeg {
    fn key(&self) -> String {
        format!("{}{}.{}", self.prefix, self.number, self.ext)
    }

    fn url_for(&self, mode: RecoveryMode) -> String {
        match mode {
            RecoveryMode::Unmuted => format!("{}{}-unmuted.{}{}", self.prefix, self.number, self.ext, self.query),
            RecoveryMode::Plain => format!("{}{}.{}{}", self.prefix, self.number, self.ext, self.query),
            RecoveryMode::Muted => format!("{}{}-muted.{}{}", self.prefix, self.number, self.ext, self.query),
        }
    }
}

/// Rewrites any `-unmuted.<ext>` DMCA segment URL to `-muted.<ext>` (returns `Some(fallback)` if rewritten).
/// Used as a zero-overhead safety fallback for raw CloudFront playlists where Twitch serves HTTP 403 on `-unmuted`.
pub fn unmuted_to_muted_url(url: &str) -> Option<String> {
    let caps = DMCA_SEG_RE.captures(url.trim())?;
    if !caps[3].eq_ignore_ascii_case("unmuted") {
        return None;
    }
    let prefix = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    let number = &caps[2];
    let ext = &caps[4];
    let query = caps.get(5).map(|m| m.as_str()).unwrap_or("");
    Some(format!("{prefix}{number}-muted.{ext}{query}"))
}

/// Scans `-muted.` and `-unmuted.` DMCA segments locally (0 network calls, 0ms), rewriting any
/// raw CloudFront `-unmuted.` segment to `-muted.` (matching XtraPlus Android `HlsPlaylistParser.java`)
/// so unlisted/recovered VODs never hit HTTP 403 when DMCA audio recovery is disabled or during previews.
pub fn normalize_unmuted_and_scan_muted(playlist_text: &str) -> (String, VodAudioState) {
    let mut lines: Vec<String> = playlist_text.lines().map(String::from).collect();
    let mut muted_raw = Vec::new();
    let mut cursor_ms = 0u64;
    let mut last_dur_ms = 10_000u64;
    let mut modified = false;

    for line in &mut lines {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#EXTINF:") {
            let secs: f64 = rest
                .split(',')
                .next()
                .unwrap_or("10.0")
                .trim()
                .parse()
                .unwrap_or(10.0);
            last_dur_ms = (secs * 1000.0).round() as u64;
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let start_ms = cursor_ms;
            let end_ms = cursor_ms + last_dur_ms;
            cursor_ms = end_ms;

            if let Some(caps) = DMCA_SEG_RE.captures(trimmed) {
                if caps[3].eq_ignore_ascii_case("unmuted") {
                    let prefix = caps.get(1).map(|m| m.as_str()).unwrap_or("");
                    let number = &caps[2];
                    let ext = &caps[4];
                    let query = caps.get(5).map(|m| m.as_str()).unwrap_or("");
                    *line = format!("{prefix}{number}-muted.{ext}{query}");
                    modified = true;
                }
                muted_raw.push((start_ms, end_ms));
            }
        }
    }

    let state = VodAudioState {
        recovered_ranges: Vec::new(),
        muted_ranges: merge_ranges(muted_raw),
        recovered_duration_ms: 0,
    };
    let out = if modified {
        lines.join("\n") + "\n"
    } else {
        playlist_text.to_string()
    };
    (out, state)
}

/// Port of XtraPlus `TvVodAudioRecovery`:
/// Probes `N-unmuted.<ext>` and plain `N.<ext>` in parallel on CloudFront
/// (up to 8 muted ranges concurrently) and returns the rewritten playlist + green/red seekbar ranges.
pub async fn process_vod_playlist(
    session: &VodAudioSession,
    http: &Client,
    playlist_url: &str,
    playlist_text: &str,
) -> (String, VodAudioState) {
    let mut lines: Vec<String> = playlist_text.lines().map(String::from).collect();
    let mut muted_segs = Vec::new();
    let mut cursor_ms = 0u64;
    let mut last_dur_ms = 10_000u64;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#EXTINF:") {
            let secs: f64 = rest.split(',').next().unwrap_or("10.0").trim().parse().unwrap_or(10.0);
            last_dur_ms = (secs * 1000.0).round() as u64;
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let start_ms = cursor_ms;
            let end_ms = cursor_ms + last_dur_ms;
            cursor_ms = end_ms;

            if let Some(caps) = DMCA_SEG_RE.captures(trimmed) {
                muted_segs.push(MutedSeg {
                    line_idx: idx,
                    prefix: caps.get(1).map(|m| m.as_str()).unwrap_or("").to_string(),
                    number: caps[2].to_string(),
                    ext: caps[4].to_string(),
                    query: caps.get(5).map(|m| m.as_str()).unwrap_or("").to_string(),
                    originally_unmuted: caps[3].eq_ignore_ascii_case("unmuted"),
                    start_ms,
                    end_ms,
                });
            }
        }
    }

    if muted_segs.is_empty() {
        return (playlist_text.to_string(), VodAudioState::default());
    }

    // Group contiguous muted segments into ranges and probe 1..3 representative points per range
    let mut ranges: Vec<Vec<usize>> = Vec::new();
    for (i, seg) in muted_segs.iter().enumerate() {
        let append = ranges
            .last()
            .and_then(|r| r.last())
            .map(|&prev_i| seg.start_ms.saturating_sub(muted_segs[prev_i].end_ms) <= 1500)
            .unwrap_or(false);
        if append {
            ranges.last_mut().unwrap().push(i);
        } else {
            ranges.push(vec![i]);
        }
    }

    // Probe all uncached ranges concurrently (max 8 in-flight, matching Android TvVodAudioRecovery)
    let mut to_probe: Vec<(usize, Vec<(String, String)>)> = Vec::new();
    let mut range_modes: Vec<Option<RecoveryMode>> = Vec::with_capacity(ranges.len());
    {
        let cache_r = session.cache.read();
        for (r_idx, range_indices) in ranges.iter().enumerate() {
            let first_key = muted_segs[range_indices[0]].key();
            if let Some(m) = cache_r.get(&first_key).copied() {
                range_modes.push(Some(m));
            } else {
                range_modes.push(None);
                let rep_indices: Vec<usize> = if range_indices.len() <= 2 {
                    range_indices.clone()
                } else {
                    vec![
                        range_indices[0],
                        range_indices[range_indices.len() / 2],
                        *range_indices.last().unwrap(),
                    ]
                };
                let urls: Vec<(String, String)> = rep_indices
                    .into_iter()
                    .map(|ri| {
                        let seg = &muted_segs[ri];
                        (
                            resolve_url(playlist_url, &seg.url_for(RecoveryMode::Unmuted)),
                            resolve_url(playlist_url, &seg.url_for(RecoveryMode::Plain)),
                        )
                    })
                    .collect();
                to_probe.push((r_idx, urls));
            }
        }
    }

    if !to_probe.is_empty() {
        let sem = Arc::new(Semaphore::new(8));
        let mut range_futs = Vec::with_capacity(to_probe.len());
        for (r_idx, urls) in to_probe {
            let sem_c = sem.clone();
            let http_c = http.clone();
            range_futs.push(async move {
                let _permit = sem_c.acquire_owned().await;
                let mut futs = Vec::with_capacity(urls.len());
                for (u_unmuted, u_plain) in urls {
                    let c = http_c.clone();
                    futs.push(async move { probe_segment(&c, &u_unmuted, &u_plain).await });
                }
                let modes = futures_util::future::join_all(futs).await;
                let decided = modes
                    .iter()
                    .find(|&&m| m == RecoveryMode::Unmuted)
                    .or_else(|| modes.iter().find(|&&m| m == RecoveryMode::Plain))
                    .copied()
                    .unwrap_or(RecoveryMode::Muted);
                (r_idx, decided)
            });
        }
        let results = futures_util::future::join_all(range_futs).await;
        let mut w = session.cache.write();
        for (r_idx, decided) in results {
            range_modes[r_idx] = Some(decided);
            for &ri in &ranges[r_idx] {
                w.insert(muted_segs[ri].key(), decided);
            }
        }
    }

    for (r_idx, range_indices) in ranges.iter().enumerate() {
        let mode = range_modes[r_idx].unwrap_or(RecoveryMode::Muted);
        for &ri in range_indices {
            let seg = &muted_segs[ri];
            if mode != RecoveryMode::Muted || seg.originally_unmuted {
                lines[seg.line_idx] = resolve_url(playlist_url, &seg.url_for(mode));
            }
        }
    }

    let cache_read = session.cache.read();
    let mut recovered_raw = Vec::new();
    let mut muted_raw = Vec::new();
    for seg in &muted_segs {
        let m = cache_read.get(&seg.key()).copied().unwrap_or(RecoveryMode::Muted);
        if m != RecoveryMode::Muted {
            recovered_raw.push((seg.start_ms, seg.end_ms));
        } else {
            muted_raw.push((seg.start_ms, seg.end_ms));
        }
    }
    let recovered_ranges = merge_ranges(recovered_raw);
    let muted_ranges = merge_ranges(muted_raw);
    let recovered_duration_ms = recovered_ranges
        .iter()
        .map(|(s, e)| e.saturating_sub(*s))
        .sum();

    let state = VodAudioState {
        recovered_ranges,
        muted_ranges,
        recovered_duration_ms,
    };

    (lines.join("\n") + "\n", state)
}

async fn probe_segment(http: &Client, unmuted_url: &str, plain_url: &str) -> RecoveryMode {
    let (unmuted_ok, plain_ok) = tokio::join!(head_ok(http, unmuted_url), head_ok(http, plain_url));
    if unmuted_ok {
        return RecoveryMode::Unmuted;
    }
    if plain_ok {
        return RecoveryMode::Plain;
    }
    RecoveryMode::Muted
}

async fn head_ok(http: &Client, url: &str) -> bool {
    let Ok(resp) = http.head(url).timeout(Duration::from_secs(3)).send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let len = resp
        .headers()
        .get(reqwest::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    len.map(|l| l > 512).unwrap_or(true)
}

fn merge_ranges(mut raw: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    if raw.is_empty() {
        return raw;
    }
    raw.sort_by_key(|r| r.0);
    let mut merged = vec![raw[0]];
    for (s, e) in raw.into_iter().skip(1) {
        let last = merged.last_mut().unwrap();
        if s <= last.1 + 500 {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dmca_regex_matches_muted_and_unmuted_cloudfront_segments() {
        let c = DMCA_SEG_RE
            .captures("https://d2nvs31859zcd8.cloudfront.net/abc/chunked/42-muted.ts")
            .unwrap();
        assert_eq!(&c[2], "42");
        assert_eq!(&c[3], "muted");
        assert_eq!(&c[4], "ts");

        let u = DMCA_SEG_RE
            .captures("https://d3stzm2eumvgb4.cloudfront.net/abc/chunked/0-unmuted.ts?foo=1")
            .unwrap();
        assert_eq!(&u[2], "0");
        assert_eq!(&u[3], "unmuted");
        assert_eq!(&u[4], "ts");
        assert_eq!(u.get(5).map(|m| m.as_str()), Some("?foo=1"));
    }

    #[test]
    fn normalize_unmuted_rewrites_raw_cloudfront_unmuted_segments_to_muted() {
        let m3u8 = "#EXTM3U\n#EXTINF:10.000,\nhttps://cdn.example/vod/0-unmuted.ts\n#EXTINF:10.000,\nhttps://cdn.example/vod/1-unmuted.ts\n#EXTINF:10.000,\nhttps://cdn.example/vod/2.ts\n";
        let (out, st) = normalize_unmuted_and_scan_muted(m3u8);
        assert!(out.contains("https://cdn.example/vod/0-muted.ts"));
        assert!(out.contains("https://cdn.example/vod/1-muted.ts"));
        assert!(out.contains("https://cdn.example/vod/2.ts"));
        assert!(!out.contains("-unmuted.ts"));
        assert_eq!(st.muted_ranges, vec![(0, 20_000)]);
        assert!(st.recovered_ranges.is_empty());
        assert_eq!(
            unmuted_to_muted_url("https://cdn.example/vod/10-unmuted.ts").as_deref(),
            Some("https://cdn.example/vod/10-muted.ts")
        );
        assert_eq!(unmuted_to_muted_url("https://cdn.example/vod/10-muted.ts"), None);
    }
}
