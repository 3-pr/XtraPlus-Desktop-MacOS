use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamInfo {
    pub stream_id: String,
    pub channel_id: String,
    pub channel_login: String,
    pub channel_name: String,
    pub title: String,
    pub game_id: Option<String>,
    pub game_name: String,
    pub viewer_count: u64,
    pub started_at: Option<String>,
    pub language: String,
    pub thumbnail_url: String,
    pub avatar_url: String,
    pub tags: Vec<String>,
    pub is_live: bool,
    pub costream_count: u8,
    #[serde(default)]
    pub notifications_enabled: bool,
}

impl StreamInfo {
    pub fn formatted_viewers(&self) -> String {
        format_compact_number(self.viewer_count)
    }

    pub fn uptime_label(&self) -> String {
        let Some(ref iso) = self.started_at else {
            return String::new();
        };
        let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) else {
            return String::new();
        };
        let secs = (chrono::Utc::now() - dt.with_timezone(&chrono::Utc))
            .num_seconds()
            .max(0);
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if h > 0 {
            format!("{h}h {m:02}m")
        } else {
            format!("{m}m")
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoInfo {
    pub id: String,
    pub channel_id: String,
    pub channel_login: String,
    pub channel_name: String,
    pub title: String,
    pub game_name: String,
    pub length_seconds: u64,
    pub view_count: u64,
    pub created_at: String,
    pub thumbnail_url: String,
    pub seek_previews_url: Option<String>,
    #[serde(default)]
    pub animated_preview_url: Option<String>,
    pub is_sub_only: bool,
    pub resume_position_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipInfo {
    pub slug: String,
    pub title: String,
    pub broadcaster_login: String,
    pub broadcaster_name: String,
    pub game_name: String,
    pub view_count: u64,
    pub duration_seconds: u32,
    pub thumbnail_url: String,
    pub created_at: String,
    #[serde(default)]
    pub video_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameInfo {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub viewers_count: u64,
    pub channels_count: u64,
    pub box_art_url: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountInfo {
    pub user_id: String,
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
    /// Code Login (`twitch.tv/activate`) OAuth token — unlocks Points, Drops, Polls, Predictions, Clips
    pub code_token: Option<String>,
    /// Web Login OAuth token — unlocks 1440p / 4K Enhanced Broadcasting
    pub web_token: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyProtocol {
    Http,
    Https,
    Socks4,
    Socks5,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomProxy {
    pub id: String,
    pub name: String,
    pub region: String,
    pub url_template: String,
    pub priority: i32,
    pub enabled: bool,
    pub builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamProxy {
    pub id: String,
    pub protocol: ProxyProtocol,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiStreamGroup {
    pub id: String,
    pub label: String,
    pub channel_logins: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VodAudioState {
    /// `(start_ms, end_ms)` ranges successfully recovered via `N-unmuted` or plain `N`
    pub recovered_ranges: Vec<(u64, u64)>,
    /// `(start_ms, end_ms)` ranges that remained muted
    pub muted_ranges: Vec<(u64, u64)>,
    pub recovered_duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AdblockLiveStatus {
    pub active: bool,
    pub engine_name: String,
    pub in_ad_break: bool,
    pub current_ad_index: u32,
    pub total_ads_in_break: u32,
    pub ad_remaining_secs: u32,
    #[serde(default)]
    pub ad_total_secs: u32,
    #[serde(default)]
    pub ad_progress_pct: u8,
    #[serde(default)]
    pub ad_start_wall_ms: i64,
    #[serde(default)]
    pub ad_end_wall_ms: i64,
    #[serde(default)]
    pub ad_roll_type: String,
    #[serde(default)]
    pub shadow_source_label: String,
    #[serde(default)]
    pub probing_source_label: String,
    #[serde(default)]
    pub is_probing: bool,
    #[serde(default)]
    pub swap_needs_backup: bool,
    #[serde(default)]
    pub live_vod_active: bool,
    #[serde(default)]
    pub max_source_label: String,
    #[serde(default)]
    pub max_source_codec: String,
    pub current_quality: String,
    pub active_proxy_name: Option<String>,
    pub session_ads_blocked: u32,
    #[serde(default)]
    pub prefetch_segments: u8,
    #[serde(default)]
    pub twitch_clock_offset_ms: i64,
    #[serde(default)]
    pub twitch_clock_calibrated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlayerTelemetry {
    pub is_playing: bool,
    pub is_paused: bool,
    pub is_buffering: bool,
    pub video_codec: String,
    pub audio_codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub hwdec_current: String,
    pub video_bitrate_kbps: f64,
    pub cache_duration_secs: f64,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub dropped_frames: i64,
    pub volume: f64,
    pub muted: bool,
}

pub fn format_compact_number(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_duration_hm(ms: u64) -> String {
    let total_mins = ms / 60_000;
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours > 0 {
        format!("{hours}h{mins:02}")
    } else {
        format!("{mins} min")
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} Go", b / GB)
    } else if b >= MB {
        format!("{:.1} Mo", b / MB)
    } else if b >= KB {
        format!("{:.0} Ko", b / KB)
    } else {
        format!("{bytes} o")
    }
}
