use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdblockMode {
    /// Unified Swap ad blocker (VAFT 2026 + automatic regional HLS proxy fallback, preserves 1440p/4K HEVC/AV1).
    /// Retired `SwapPlus` configs automatically migrate to `Swap` on load (XtraPlus 1.4.22 parity).
    #[serde(alias = "SwapPlus")]
    Swap,
    /// Ongoing live CDN VOD (`index-dvr.m3u8`, ~30s behind live, zero server ads, 1440p/4K)
    Vod,
    /// Route playlists through configured HTTP/HTTPS/SOCKS/Custom proxies
    Proxy,
    /// Direct Twitch playback without adblock
    Off,
}

impl Default for AdblockMode {
    fn default() -> Self {
        Self::Swap
    }
}

impl AdblockMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Swap => "Swap / VAFT",
            Self::Vod => "Adblock (VOD)",
            Self::Proxy => "Proxy",
            Self::Off => "Désactivé",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Swap => "Swap",
            Self::Vod => "VOD",
            Self::Proxy => "Proxy",
            Self::Off => "Off",
        }
    }

    pub fn all() -> &'static [Self] {
        &[Self::Swap, Self::Vod, Self::Proxy, Self::Off]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HwDecMode {
    /// Automatically picks D3D11VA / DXVA2 when supported and falls back safely to dav1d/CPU
    AutoSafe,
    /// Force Direct3D 11 Video Acceleration
    D3d11va,
    /// Pure CPU decoding (fallback for broken drivers)
    Software,
}

impl Default for HwDecMode {
    fn default() -> Self {
        Self::AutoSafe
    }
}

impl HwDecMode {
    pub fn mpv_value(&self) -> &'static str {
        match self {
            Self::AutoSafe => "auto-safe",
            Self::D3d11va => "d3d11va",
            Self::Software => "no",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::AutoSafe => "Auto-Safe (D3D11VA + fallback CPU)",
            Self::D3d11va => "D3D11VA (GPU forcé)",
            Self::Software => "Logiciel (CPU)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BufferPreset {
    Default,
    Stability,
    LowLatency,
    Custom,
}

impl Default for BufferPreset {
    fn default() -> Self {
        Self::Default
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BufferConfig {
    pub preset: BufferPreset,
    pub cache_secs: f64,
    pub live_target_offset_ms: u32,
    pub proxy_timeout_ms: u32,
}

impl Default for BufferConfig {
    fn default() -> Self {
        Self {
            preset: BufferPreset::Default,
            cache_secs: 15.0,
            live_target_offset_ms: 2500,
            proxy_timeout_ms: 3000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppThemeMode {
    DarkViolet,
    Tinted,
    Amoled,
    Light,
}

impl Default for AppThemeMode {
    fn default() -> Self {
        Self::DarkViolet
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccentColor {
    Violet,
    Indigo,
    Blue,
    Cyan,
    Teal,
    Emerald,
    Lime,
    Amber,
    Orange,
    Red,
    Rose,
    Silver,
    Custom,
}

impl Default for AccentColor {
    fn default() -> Self {
        Self::Violet
    }
}

impl AccentColor {
    pub fn rgb(&self) -> [f32; 3] {
        match self {
            Self::Violet => [0.569, 0.275, 1.0],
            Self::Indigo => [0.388, 0.400, 0.945],
            Self::Blue => [0.231, 0.510, 0.965],
            Self::Cyan => [0.055, 0.647, 0.914],
            Self::Teal => [0.078, 0.722, 0.651],
            Self::Emerald => [0.063, 0.725, 0.506],
            Self::Lime => [0.518, 0.800, 0.086],
            Self::Amber => [0.961, 0.620, 0.043],
            Self::Orange => [0.976, 0.451, 0.086],
            Self::Red => [0.937, 0.267, 0.267],
            Self::Rose => [0.957, 0.247, 0.369],
            Self::Silver => [0.580, 0.639, 0.722],
            Self::Custom => [0.569, 0.275, 1.0],
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Violet => "Violet",
            Self::Indigo => "Indigo",
            Self::Blue => "Bleu",
            Self::Cyan => "Cyan",
            Self::Teal => "Turquoise",
            Self::Emerald => "Émeraude",
            Self::Lime => "Citron",
            Self::Amber => "Ambre",
            Self::Orange => "Orange",
            Self::Red => "Rouge",
            Self::Rose => "Rose",
            Self::Silver => "Argent",
            Self::Custom => "Personnalisée",
        }
    }

    pub fn all() -> &'static [Self] {
        &[
            Self::Violet,
            Self::Indigo,
            Self::Blue,
            Self::Cyan,
            Self::Teal,
            Self::Emerald,
            Self::Lime,
            Self::Amber,
            Self::Orange,
            Self::Red,
            Self::Rose,
            Self::Silver,
            Self::Custom,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatPlacement {
    Right,
    Left,
    Bottom,
    Hidden,
}

impl Default for ChatPlacement {
    fn default() -> Self {
        Self::Right
    }
}

fn default_true() -> bool {
    true
}

fn default_chat_delay_mode() -> u8 {
    1
}

fn default_video_engine() -> String {
    "mpv".to_string()
}

fn default_adaptive_speed_max() -> f64 {
    1.03
}

fn default_adaptive_speed_min() -> f64 {
    0.97
}

fn default_custom_buffer_sec() -> f64 {
    2.0
}

fn default_buffer_preset() -> String {
    "default".to_string()
}

fn default_ms_quality_profile() -> String {
    "auto".to_string()
}

fn default_ms_custom_caps() -> [u32; 5] {
    [0, 720, 720, 480, 480]
}

fn default_auto_pip_mode() -> String {
    "off".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerConfig {
    pub hwdec: HwDecMode,
    pub supported_codecs: String,
    pub default_quality: String,
    pub include_token_for_streams: bool,
    pub audio_compressor: bool,
    pub volume_percent: f64,
    pub per_streamer_volume: bool,
    #[serde(default = "default_true")]
    pub wheel_volume_enabled: bool,
    pub wheel_volume_step: f64,
    pub live_dvr_enabled: bool,
    pub sub_only_vod_bypass: bool,
    pub dmca_vod_audio_recovery: bool,
    pub sync_vod_history: bool,
    pub exclude_lives_from_continue_watching: bool,
    pub free_zoom_enabled: bool,
    pub show_adblock_badge: bool,
    pub hide_screen_during_ads: bool,
    #[serde(default = "default_true")]
    pub low_latency_mode: bool,
    #[serde(default = "default_true")]
    pub hover_video_preview: bool,
    #[serde(default = "default_true")]
    pub hud_show_dvr_skip: bool,
    #[serde(default = "default_true")]
    pub hud_show_quality: bool,
    #[serde(default = "default_true")]
    pub hud_show_clip: bool,
    #[serde(default = "default_true")]
    pub hud_show_screenshot: bool,
    #[serde(default = "default_true")]
    pub hud_show_pip: bool,
    #[serde(default = "default_true")]
    pub hud_show_chat_overlay: bool,
    #[serde(default = "default_true")]
    pub hud_show_theatre: bool,
    #[serde(default)]
    pub audio_boost_200: bool,
    /// Video playback engine: `"mpv"` (native embedded libmpv D3D11, 1440p/4K HEVC & AV1 without Windows extensions) or `"webview"` (fallback HTML5/hls.js)
    #[serde(default = "default_video_engine")]
    pub video_engine: String,
    /// Live adaptive speed controller (disabled by default; enabled via "low_latency" or "custom" preset)
    #[serde(default)]
    pub adaptive_live_speed: bool,
    /// Max catch-up playback rate when adaptive speed is enabled (1.03..=1.05)
    #[serde(default = "default_adaptive_speed_max")]
    pub adaptive_speed_max: f64,
    /// Min buffer-recovery playback rate when adaptive speed is enabled (0.95..=0.97)
    #[serde(default = "default_adaptive_speed_min")]
    pub adaptive_speed_min: f64,
    /// Custom minimum startup buffer in seconds (used only when `buffer_preset == "custom"`, 1.0..=5.0)
    #[serde(default = "default_custom_buffer_sec")]
    pub custom_startup_buffer_sec: f64,
    /// Custom target minimum buffer in seconds (used only when `buffer_preset == "custom"`, 1.0..=5.0)
    #[serde(default = "default_custom_buffer_sec")]
    pub custom_target_buffer_sec: f64,
    /// Buffer / latency preset: "default" (default: low latency fixed 1.00x) | "low_latency" | "stability" | "custom"
    #[serde(default = "default_buffer_preset")]
    pub buffer_preset: String,
    /// Last manually selected video quality (used when `default_quality == "remember"`)
    #[serde(default)]
    pub last_selected_quality: String,
    /// Enhanced video sharpness (routes video through Chromium's GPU compositor scaler instead of soft Windows MPO bilinear downscaling; OFF by default)
    #[serde(default)]
    pub enhanced_sharpness: bool,
    /// Use native HTML5 requestFullscreen instead of borderless Electron window fullscreen (OFF by default: borderless fullscreen avoids Windows DWM/MPO stutter with chat)
    #[serde(default)]
    pub native_fullscreen_mode: bool,
    /// Compatible video rendering mode on Windows (legacy boolean kept for backwards compatibility; migrated to `compat_video_render_mode`)
    #[serde(default)]
    pub compat_video_render: bool,
    /// Compatible video rendering mode on Windows: "off" (default) | "no_overlays" (disables MPO video overlays without breaking Windows 11 Alt+Tab) | "opengl" (alternative OpenGL backend)
    #[serde(default)]
    pub compat_video_render_mode: String,
    /// Multi-Stream quality profile: "auto" (PC default) | "potato" | "low" | "medium" | "balanced" | "high" | "max" | "custom"
    #[serde(default = "default_ms_quality_profile")]
    pub multistream_quality_profile: String,
    /// Custom Multi-Stream max heights for [2, 3, 4, 5, 6] streams (0 = Max, 72030 = 720p30)
    #[serde(default = "default_ms_custom_caps")]
    pub multistream_custom_caps: [u32; 5],
    /// Desktop Auto Picture-in-Picture mode: "off" (default) | "minimize" | "blur"
    #[serde(default = "default_auto_pip_mode")]
    pub auto_pip_mode: String,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            hwdec: HwDecMode::AutoSafe,
            supported_codecs: "av1,h265,h264".to_string(),
            default_quality: "best".to_string(),
            include_token_for_streams: true,
            audio_compressor: false,
            volume_percent: 80.0,
            per_streamer_volume: true,
            wheel_volume_enabled: true,
            wheel_volume_step: 5.0,
            live_dvr_enabled: true,
            sub_only_vod_bypass: true,
            dmca_vod_audio_recovery: true,
            sync_vod_history: true,
            exclude_lives_from_continue_watching: true,
            free_zoom_enabled: true,
            show_adblock_badge: true,
            hide_screen_during_ads: false,
            low_latency_mode: true,
            hover_video_preview: true,
            hud_show_dvr_skip: true,
            hud_show_quality: true,
            hud_show_clip: true,
            hud_show_screenshot: true,
            hud_show_pip: true,
            hud_show_chat_overlay: true,
            hud_show_theatre: true,
            audio_boost_200: false,
            video_engine: default_video_engine(),
            adaptive_live_speed: false,
            adaptive_speed_max: default_adaptive_speed_max(),
            adaptive_speed_min: default_adaptive_speed_min(),
            custom_startup_buffer_sec: default_custom_buffer_sec(),
            custom_target_buffer_sec: default_custom_buffer_sec(),
            buffer_preset: default_buffer_preset(),
            last_selected_quality: String::new(),
            enhanced_sharpness: false,
            native_fullscreen_mode: false,
            compat_video_render: false,
            compat_video_render_mode: String::new(),
            multistream_quality_profile: default_ms_quality_profile(),
            multistream_custom_caps: default_ms_custom_caps(),
            auto_pip_mode: default_auto_pip_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatConfig {
    pub placement: ChatPlacement,
    pub width_px: f32,
    #[serde(default = "default_chat_height_px")]
    pub height_px: f32,
    pub font_size: f32,
    pub emote_size: f32,
    pub split_chat: bool,
    pub timestamps: bool,
    pub bold_usernames: bool,
    pub readable_username_colors: bool,
    pub enable_7tv: bool,
    pub enable_7tv_paints: bool,
    pub enable_7tv_live_updates: bool,
    pub enable_bttv: bool,
    pub enable_ffz: bool,
    pub zero_width_emotes: bool,
    pub animated_emotes: bool,
    pub show_deleted_messages: bool,
    pub hide_bots: bool,
    pub anti_spam_collapse: bool,
    pub slow_rate_per_sec: u8,
    #[serde(default = "default_chat_delay_mode")]
    pub delay_mode: u8,
    pub delay_seconds: u8,
    pub max_messages: usize,
    pub auto_claim_channel_points: bool,
    #[serde(default)]
    pub auto_claim_drops: bool,
    /// Opt-in automatic Twitch Drops claiming (OFF by default for both new and migrated configs)
    #[serde(default)]
    pub auto_claim_drops_enabled: bool,
    pub show_polls_predictions: bool,
    #[serde(default = "default_true")]
    pub show_pinned_messages: bool,
    pub auto_switch_raids: bool,
    pub recent_messages_enabled: bool,
    pub recent_messages_url: String,
    pub blocked_users: Vec<String>,
    pub blocked_keywords: Vec<String>,
    pub highlighted_users: Vec<String>,
    #[serde(default)]
    pub highlight_keywords: Vec<String>,
    #[serde(default = "default_true")]
    pub show_reply_threads: bool,
    #[serde(default)]
    pub reverse_order: bool,
    #[serde(default)]
    pub anonymous_mode: bool,
    #[serde(default = "default_true")]
    pub highlight_roles: bool,
    #[serde(default)]
    pub timestamps_seconds: bool,
    #[serde(default = "default_hover_pause_mode")]
    pub hover_pause_mode: String,
    #[serde(default = "default_true")]
    pub input_history_enabled: bool,
    #[serde(default)]
    pub double_click_reply: bool,
    #[serde(default)]
    pub hide_clutter_badges: bool,
    #[serde(default)]
    pub hide_system_notices: bool,
    #[serde(default)]
    pub hide_announcements: bool,
    #[serde(default = "default_true")]
    pub highlight_mentions_red: bool,
    #[serde(default)]
    pub sound_on_mention: bool,
    #[serde(default = "default_true")]
    pub show_bot_badge: bool,
    #[serde(default = "default_split_chat_color")]
    pub split_chat_color: String,
    #[serde(default = "default_highlight_color")]
    pub highlight_color: String,
    #[serde(default = "default_normal_str")]
    pub message_density: String,
    #[serde(default = "default_true")]
    pub show_hype_train: bool,
    /// Overlay Twitch chat on top of the stream video player (Anu-style transparent overlay)
    #[serde(default)]
    pub overlay_enabled: bool,
    /// Automatically switch chat into floating overlay mode when entering fullscreen
    #[serde(default)]
    pub overlay_auto_fullscreen: bool,
    /// Chat overlay background opacity (0.0 = fully transparent .. 0.95 = frosted dark)
    #[serde(default = "default_chat_overlay_opacity")]
    pub overlay_opacity: f32,
    /// Read-only / click-through mode so clicks and wheel pass through to the video
    #[serde(default)]
    pub overlay_click_through: bool,
    /// Show the chat composer footer inside the overlay so messages can be sent without leaving fullscreen
    #[serde(default = "default_true")]
    pub overlay_show_input: bool,
    /// Overlay X position as fraction of video stage width (0.0..=1.0)
    #[serde(default = "default_chat_overlay_x_pct")]
    pub overlay_x_pct: f32,
    /// Overlay Y position as fraction of video stage height (0.0..=1.0)
    #[serde(default = "default_chat_overlay_y_pct")]
    pub overlay_y_pct: f32,
    /// Overlay width in pixels (240..=620)
    #[serde(default = "default_chat_overlay_w_px")]
    pub overlay_w_px: f32,
    /// Overlay height as fraction of video stage height (0.28..=0.96)
    #[serde(default = "default_chat_overlay_h_pct")]
    pub overlay_h_pct: f32,
    /// Overlay anchor preset: "" / "free" | "left" | "right" | "tl" | "tr" | "bl" | "br"
    #[serde(default)]
    pub overlay_anchor: String,
    /// Custom overlay background hex color (empty = theme default dark/light)
    #[serde(default)]
    pub overlay_bg_color: String,
    /// Overlay-specific chat font size in px (0.0 = inherit global chat font size)
    #[serde(default)]
    pub overlay_font_size: f32,
    /// Remember overlay position, size and anchor separately per channel
    #[serde(default)]
    pub overlay_per_channel: bool,
    /// Chat-only font family preset: "system" (default) | "inherit" | "inter" | "jakarta" | "dmsans" | "jetbrains"
    #[serde(default = "default_chat_font_family")]
    pub font_family: String,
    /// Native Chromium spellchecker & right-click suggestions in chat input
    #[serde(default = "default_true")]
    pub spellcheck: bool,
    /// Bypass Twitch's identical-message cooldown by alternating an invisible Unicode U+E0000 suffix (7TV-style)
    #[serde(default)]
    pub allow_duplicate_messages: bool,
    /// Automatically resume paused chat scrolling after copying text from chat messages
    #[serde(default)]
    pub resume_scroll_on_copy: bool,
    /// Render native Twitch GIPHY GIFs inline in chat messages
    #[serde(default = "default_true")]
    pub show_gifs: bool,
}

fn default_chat_font_family() -> String {
    "system".to_string()
}

fn default_chat_overlay_opacity() -> f32 {
    0.58
}

fn default_chat_overlay_x_pct() -> f32 {
    0.72
}

fn default_chat_overlay_y_pct() -> f32 {
    0.06
}

fn default_chat_overlay_w_px() -> f32 {
    340.0
}

fn default_chat_overlay_h_pct() -> f32 {
    0.80
}

fn default_normal_str() -> String {
    "normal".to_string()
}

fn default_hover_pause_mode() -> String {
    "leave".to_string()
}

fn default_chat_height_px() -> f32 {
    320.0
}

fn default_split_chat_color() -> String {
    "#201c2e".to_string()
}

fn default_highlight_color() -> String {
    "#9146ff".to_string()
}

impl Default for ChatConfig {
    fn default() -> Self {
        Self {
            placement: ChatPlacement::Right,
            width_px: 340.0,
            height_px: default_chat_height_px(),
            font_size: 13.5,
            emote_size: 28.0,
            split_chat: true,
            timestamps: false,
            bold_usernames: true,
            readable_username_colors: true,
            enable_7tv: true,
            enable_7tv_paints: true,
            enable_7tv_live_updates: true,
            enable_bttv: true,
            enable_ffz: true,
            zero_width_emotes: true,
            animated_emotes: true,
            show_deleted_messages: true,
            hide_bots: false,
            anti_spam_collapse: false,
            slow_rate_per_sec: 0,
            delay_mode: 1,
            delay_seconds: 5,
            max_messages: 600,
            auto_claim_channel_points: true,
            auto_claim_drops: false,
            auto_claim_drops_enabled: false,
            show_polls_predictions: true,
            show_pinned_messages: true,
            auto_switch_raids: false,
            recent_messages_enabled: true,
            recent_messages_url: "https://recent-messages.robotty.de/api/v2/recent-messages/$channel".to_string(),
            blocked_users: Vec::new(),
            blocked_keywords: Vec::new(),
            highlighted_users: Vec::new(),
            highlight_keywords: Vec::new(),
            show_reply_threads: true,
            reverse_order: false,
            anonymous_mode: false,
            highlight_roles: true,
            timestamps_seconds: false,
            hover_pause_mode: default_hover_pause_mode(),
            input_history_enabled: true,
            double_click_reply: false,
            hide_clutter_badges: false,
            hide_system_notices: false,
            hide_announcements: false,
            highlight_mentions_red: true,
            sound_on_mention: false,
            show_bot_badge: true,
            split_chat_color: default_split_chat_color(),
            highlight_color: default_highlight_color(),
            message_density: default_normal_str(),
            show_hype_train: true,
            overlay_enabled: false,
            overlay_auto_fullscreen: false,
            overlay_opacity: default_chat_overlay_opacity(),
            overlay_click_through: false,
            overlay_show_input: true,
            overlay_x_pct: default_chat_overlay_x_pct(),
            overlay_y_pct: default_chat_overlay_y_pct(),
            overlay_w_px: default_chat_overlay_w_px(),
            overlay_h_pct: default_chat_overlay_h_pct(),
            overlay_anchor: String::new(),
            overlay_bg_color: String::new(),
            overlay_font_size: 0.0,
            overlay_per_channel: false,
            font_family: default_chat_font_family(),
            spellcheck: true,
            allow_duplicate_messages: false,
            resume_scroll_on_copy: false,
            show_gifs: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HomeRowEntry {
    pub id: String,
    pub enabled: bool,
}

fn default_home_rows() -> Vec<HomeRowEntry> {
    vec![
        HomeRowEntry { id: "followed".into(), enabled: true },
        HomeRowEntry { id: "favorites".into(), enabled: false },
        HomeRowEntry { id: "multistreams".into(), enabled: true },
        HomeRowEntry { id: "resume".into(), enabled: true },
        HomeRowEntry { id: "recommended".into(), enabled: true },
        HomeRowEntry { id: "popular".into(), enabled: true },
        HomeRowEntry { id: "recent_channels".into(), enabled: true },
        HomeRowEntry { id: "followed_videos".into(), enabled: true },
        HomeRowEntry { id: "followed_clips".into(), enabled: false },
        HomeRowEntry { id: "games".into(), enabled: true },
        HomeRowEntry { id: "offline_channels".into(), enabled: false },
        HomeRowEntry { id: "stats".into(), enabled: true },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiConfig {
    pub language: String,
    pub theme: AppThemeMode,
    pub accent: AccentColor,
    pub sidebar_collapsed: bool,
    pub grid_columns: u8,
    pub show_stream_language_badge: bool,
    pub live_notifications_enabled: bool,
    pub preferred_languages: Vec<String>,
    pub hidden_categories: Vec<String>,
    #[serde(default)]
    pub hidden_channels: Vec<String>,
    #[serde(default)]
    pub debug_logs_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub sidebar_hide_offline: bool,
    #[serde(default)]
    pub sidebar_always_expanded: bool,
    #[serde(default)]
    pub sidebar_hide_recommended: bool,
    #[serde(default)]
    pub sidebar_hide_similar: bool,
    #[serde(default = "default_sidebar_sort")]
    pub sidebar_sort: String,
    #[serde(default)]
    pub notified_channels: Vec<String>,
    #[serde(default = "default_true")]
    pub sidebar_hover_preview: bool,
    #[serde(default = "default_custom_accent_hex")]
    pub custom_accent_hex: String,
    #[serde(default = "default_normal_str")]
    pub card_density: String,
    #[serde(default = "default_ui_radius")]
    pub ui_radius: String,
    #[serde(default = "default_startup_page")]
    pub startup_page: String,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default = "default_home_rows")]
    pub home_rows: Vec<HomeRowEntry>,
    #[serde(default = "default_true")]
    pub sidebar_show_streaks_hype: bool,
    #[serde(default)]
    pub hidden_nav_tabs: Vec<String>,
    /// Minimize main window to Windows system tray on close (`X`) — stops all playback and keeps only live notifications active (OFF by default)
    #[serde(default)]
    pub minimize_to_tray: bool,
    /// Automatically launch XtraPlus Desktop when Windows starts (OFF by default)
    #[serde(default)]
    pub launch_on_startup: bool,
    /// Suppress Windows live notifications while watching a stream in fullscreen (OFF by default)
    #[serde(default)]
    pub dnd_fullscreen_notifs: bool,
    /// Record local watch statistics (watch time, bandwidth, top channels, ad breaks) in local SQLite (ON by default)
    #[serde(default = "default_true")]
    pub watch_stats_enabled: bool,
    /// Install app updates silently via NSIS /S without walking through the wizard (OFF by default; ignored in portable mode)
    #[serde(default)]
    pub silent_updates: bool,
    /// Automatically download & verify updates in the background without modal popups and install silently on restart/quit (OFF by default; ignored in portable mode)
    #[serde(default)]
    pub auto_update_background: bool,
    /// UI font family preset: "inter" (default) | "system" | "jakarta" | "dmsans" | "jetbrains"
    #[serde(default = "default_ui_font")]
    pub ui_font: String,
}

fn default_ui_font() -> String {
    "inter".to_string()
}

fn default_custom_accent_hex() -> String {
    "#9146ff".to_string()
}

fn default_ui_radius() -> String {
    "modern".to_string()
}

fn default_startup_page() -> String {
    "dashboard".to_string()
}

fn default_sidebar_sort() -> String {
    "viewers".to_string()
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            language: "auto".to_string(),
            theme: AppThemeMode::DarkViolet,
            accent: AccentColor::Violet,
            sidebar_collapsed: false,
            grid_columns: 4,
            show_stream_language_badge: true,
            live_notifications_enabled: true,
            preferred_languages: vec!["auto".to_string()],
            hidden_categories: Vec::new(),
            hidden_channels: Vec::new(),
            debug_logs_enabled: false,
            auto_check_updates: true,
            sidebar_hide_offline: false,
            sidebar_always_expanded: false,
            sidebar_hide_recommended: false,
            sidebar_hide_similar: false,
            sidebar_sort: default_sidebar_sort(),
            notified_channels: Vec::new(),
            sidebar_hover_preview: true,
            custom_accent_hex: default_custom_accent_hex(),
            card_density: default_normal_str(),
            ui_radius: default_ui_radius(),
            startup_page: default_startup_page(),
            reduced_motion: false,
            home_rows: default_home_rows(),
            sidebar_show_streaks_hype: true,
            hidden_nav_tabs: Vec::new(),
            minimize_to_tray: false,
            launch_on_startup: false,
            dnd_fullscreen_notifs: false,
            watch_stats_enabled: true,
            silent_updates: false,
            auto_update_background: false,
            ui_font: default_ui_font(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HlsProxyEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub region: String,
    pub url_template: String,
    pub enabled: bool,
    #[serde(default)]
    pub builtin: bool,
}

pub fn default_builtin_hls_proxies() -> Vec<HlsProxyEntry> {
    [
        ("luminous-eu", "Luminous EU", "EU", "eu.luminous.dev/live/$channel", true),
        ("luminous-eu2", "Luminous EU 2", "EU", "eu2.luminous.dev/live/$channel", true),
        ("luminous-eu3", "Luminous EU 3", "EU", "eu3.luminous.dev/live/$channel", true),
        ("luminous-as", "Luminous AS", "AS", "as.luminous.dev/live/$channel", true),
        ("nadeko", "Nadeko", "EU", "twitch-al.nadeko.net/live/$channel", true),
        ("perfprod-eu", "PerfProd EU", "EU", "lb-eu.cdn-perfprod.com/live/$channel", true),
        ("perfprod-eu2", "PerfProd EU 2", "EU", "lb-eu2.cdn-perfprod.com/live/$channel", true),
        ("perfprod-eu3", "PerfProd EU 3", "EU", "lb-eu3.cdn-perfprod.com/live/$channel", true),
        ("perfprod-eu4", "PerfProd EU 4", "EU", "lb-eu4.cdn-perfprod.com/live/$channel", true),
        ("perfprod-eu5", "PerfProd EU 5", "EU", "lb-eu5.cdn-perfprod.com/live/$channel", true),
        ("perfprod-na", "PerfProd NA", "NA", "lb-na.cdn-perfprod.com/live/$channel", false),
        ("perfprod-sa", "PerfProd SA", "SA", "lb-sa.cdn-perfprod.com/live/$channel", false),
        ("perfprod-as", "PerfProd AS", "AS", "lb-as.cdn-perfprod.com/live/$channel", false),
    ]
    .into_iter()
    .map(|(id, name, region, url, enabled)| HlsProxyEntry {
        id: id.to_string(),
        name: name.to_string(),
        region: region.to_string(),
        url_template: url.to_string(),
        enabled,
        builtin: true,
    })
    .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetProxyEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_net_proxy_protocol")]
    pub protocol: String,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub builtin: bool,
}

fn default_net_proxy_protocol() -> String {
    "http".to_string()
}

impl NetProxyEntry {
    pub fn to_proxy_url(&self) -> String {
        let host = self.host.trim();
        if host.is_empty() {
            return String::new();
        }
        if host.contains("://") {
            return host.to_string();
        }
        let scheme = match self.protocol.trim().to_ascii_lowercase().as_str() {
            "https" => "https",
            "socks5" | "socks" | "socks5h" => "socks5",
            "socks4" | "socks4a" => "socks4",
            _ => "http",
        };
        let auth = if !self.username.trim().is_empty() {
            format!("{}:{}@", self.username.trim(), self.password)
        } else {
            String::new()
        };
        format!("{scheme}://{auth}{host}:{}", self.port)
    }
}

pub fn default_builtin_net_proxies() -> Vec<NetProxyEntry> {
    vec![NetProxyEntry {
        id: "perfprod-firefox-http".to_string(),
        name: "PerfProd Firefox HTTP".to_string(),
        protocol: "http".to_string(),
        host: "firefox.api.cdn-perfprod.com".to_string(),
        port: 2023,
        username: String::new(),
        password: String::new(),
        enabled: true,
        builtin: true,
    }]
}

fn default_net_proxy_timeout_ms() -> u32 {
    3500
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyConfig {
    #[serde(default = "default_builtin_hls_proxies")]
    pub hls_proxies: Vec<HlsProxyEntry>,
    #[serde(default)]
    pub net_proxy_enabled: bool,
    #[serde(default)]
    pub net_proxy_url: String,
    #[serde(default = "default_builtin_net_proxies")]
    pub net_proxies: Vec<NetProxyEntry>,
    #[serde(default = "default_net_proxy_timeout_ms")]
    pub net_proxy_timeout_ms: u32,
}

impl Default for ProxyConfig {
    fn default() -> Self {
        Self {
            hls_proxies: default_builtin_hls_proxies(),
            net_proxy_enabled: false,
            net_proxy_url: String::new(),
            net_proxies: default_builtin_net_proxies(),
            net_proxy_timeout_ms: default_net_proxy_timeout_ms(),
        }
    }
}

impl ProxyConfig {
    pub fn normalize(&mut self) {
        let builtins = default_builtin_hls_proxies();
        // Backfill missing friendly names & region tags on existing saved configs
        for entry in &mut self.hls_proxies {
            if entry.name.trim().is_empty() || entry.region.trim().is_empty() {
                if let Some(b) = builtins.iter().find(|b| {
                    b.id == entry.id || b.url_template.eq_ignore_ascii_case(&entry.url_template)
                }) {
                    if entry.name.trim().is_empty() {
                        entry.name = b.name.clone();
                    }
                    if entry.region.trim().is_empty() {
                        entry.region = b.region.clone();
                    }
                } else if entry.name.trim().is_empty() {
                    let host = entry
                        .url_template
                        .trim()
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .split('/')
                        .next()
                        .unwrap_or("Proxy perso");
                    entry.name = host.to_string();
                }
            }
        }
        // Auto-add Nadeko if missing from an older config.json (exact XtraPlus addDefaultProxy behavior)
        let has_nadeko = self
            .hls_proxies
            .iter()
            .any(|p| p.url_template.to_ascii_lowercase().contains("nadeko.net"));
        if !has_nadeko {
            if let Some(nadeko) = builtins.into_iter().find(|b| b.id == "nadeko") {
                let insert_at = self.hls_proxies.len().min(4);
                self.hls_proxies.insert(insert_at, nadeko);
            }
        }
        // Ensure built-in XtraPlus HTTP proxy (firefox.api.cdn-perfprod.com:2023) is always present
        if self.net_proxies.is_empty() {
            self.net_proxies = default_builtin_net_proxies();
            let legacy = self.net_proxy_url.trim().to_string();
            if !legacy.is_empty() && !legacy.contains("firefox.api.cdn-perfprod.com") {
                let (proto, rest) = if let Some((s, r)) = legacy.split_once("://") {
                    (s.to_ascii_lowercase(), r)
                } else {
                    ("http".to_string(), legacy.as_str())
                };
                let host_port = rest.rsplit('@').next().unwrap_or(rest).split('/').next().unwrap_or("");
                let (host, port) = match host_port.rsplit_once(':') {
                    Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(8080)),
                    None => (host_port.to_string(), 8080),
                };
                if !host.is_empty() {
                    self.net_proxies.insert(
                        0,
                        NetProxyEntry {
                            id: "migrated-custom".to_string(),
                            name: format!("Proxy perso ({host})"),
                            protocol: proto,
                            host,
                            port,
                            username: String::new(),
                            password: String::new(),
                            enabled: true,
                            builtin: false,
                        },
                    );
                }
            }
        }
    }
}

fn default_discord_activity_type() -> u8 {
    3 // Watching
}

fn default_discord_status_display() -> u8 {
    2
}

fn default_discord_timestamp_mode() -> String {
    "session".to_string()
}

fn default_discord_details() -> String {
    "{streamer} · {game}".to_string()
}

fn default_discord_state() -> String {
    "{title}".to_string()
}

fn default_discord_image_mode() -> String {
    "avatar".to_string()
}

fn default_discord_large_text() -> String {
    "{mode} · {streamer}".to_string()
}

fn default_discord_btn1_label() -> String {
    "Watch on Twitch".to_string()
}

fn default_discord_btn1_url() -> String {
    "{url}".to_string()
}

fn default_discord_btn2_label() -> String {
    "XtraPlus Desktop".to_string()
}

fn default_discord_btn2_url() -> String {
    "https://github.com/razeNFR/XtraPlus-Desktop".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscordRpcConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub client_id: String,
    /// Discord activity type: 3 = Watching (default), 2 = Listening, 0 = Playing
    #[serde(default = "default_discord_activity_type")]
    pub activity_type: u8,
    /// Discord member-list status text: 2 = Details/Streamer (default), 1 = State/Title, 0 = App name
    #[serde(default = "default_discord_status_display")]
    pub status_display_type: u8,
    /// Live timestamp source: "session" (time since you started watching, default) | "stream" (broadcaster uptime)
    #[serde(default = "default_discord_timestamp_mode")]
    pub timestamp_mode: String,
    #[serde(default = "default_discord_details")]
    pub details_template: String,
    #[serde(default = "default_discord_state")]
    pub state_template: String,
    /// Large image source: "avatar" | "thumbnail" | "game"
    #[serde(default = "default_discord_image_mode")]
    pub large_image_mode: String,
    #[serde(default = "default_discord_large_text")]
    pub large_text_template: String,
    #[serde(default = "default_true")]
    pub show_timestamps: bool,
    #[serde(default)]
    pub hide_when_paused: bool,
    #[serde(default = "default_true")]
    pub show_button1: bool,
    #[serde(default = "default_discord_btn1_label")]
    pub button1_label: String,
    #[serde(default = "default_discord_btn1_url")]
    pub button1_url: String,
    #[serde(default = "default_true")]
    pub show_button2: bool,
    #[serde(default = "default_discord_btn2_label")]
    pub button2_label: String,
    #[serde(default = "default_discord_btn2_url")]
    pub button2_url: String,
}

impl Default for DiscordRpcConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            client_id: String::new(),
            activity_type: default_discord_activity_type(),
            status_display_type: default_discord_status_display(),
            timestamp_mode: default_discord_timestamp_mode(),
            details_template: default_discord_details(),
            state_template: default_discord_state(),
            large_image_mode: default_discord_image_mode(),
            large_text_template: default_discord_large_text(),
            show_timestamps: true,
            hide_when_paused: false,
            show_button1: true,
            button1_label: default_discord_btn1_label(),
            button1_url: default_discord_btn1_url(),
            show_button2: true,
            button2_label: default_discord_btn2_label(),
            button2_url: default_discord_btn2_url(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub adblock_mode: AdblockMode,
    pub buffer: BufferConfig,
    pub player: PlayerConfig,
    pub chat: ChatConfig,
    pub ui: UiConfig,
    #[serde(default)]
    pub proxies: ProxyConfig,
    #[serde(default)]
    pub discord_rpc: DiscordRpcConfig,
    pub gql_client_id_web: String,
    pub gql_client_id_android: String,
    /// Persistent per-install `X-Device-Id` for Twitch GQL endpoints that require one (Android parity)
    #[serde(default)]
    pub gql_device_id: String,
    pub active_account_id: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            adblock_mode: AdblockMode::Swap,
            buffer: BufferConfig::default(),
            player: PlayerConfig::default(),
            chat: ChatConfig::default(),
            ui: UiConfig::default(),
            proxies: ProxyConfig::default(),
            discord_rpc: DiscordRpcConfig::default(),
            gql_client_id_web: "kimne78kx3ncx6brgo4mv6wki5h1ko".to_string(),
            gql_client_id_android: "kd1unb4b3q4t58fwlpcbzcbnm76a8fp".to_string(),
            gql_device_id: String::new(),
            active_account_id: None,
        }
    }
}

impl AppConfig {
    pub fn load_or_default(path: &Path) -> Self {
        let mut cfg: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        cfg.proxies.normalize();
        cfg
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(path, json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ui_has_logs_off_and_auto_updates_on() {
        let cfg = AppConfig::default();
        assert!(!cfg.ui.debug_logs_enabled);
        assert!(cfg.ui.auto_check_updates);
        assert!(!cfg.player.adaptive_live_speed);
        assert!((cfg.player.adaptive_speed_max - 1.03).abs() < 1e-6);
        assert!((cfg.player.adaptive_speed_min - 0.97).abs() < 1e-6);
        assert_eq!(cfg.player.buffer_preset, "default");
        assert_eq!(cfg.player.default_quality, "best");
        assert!(cfg.player.last_selected_quality.is_empty());
        assert!(!cfg.player.enhanced_sharpness);
        assert!(!cfg.player.native_fullscreen_mode);
        assert!(!cfg.player.compat_video_render);
        assert!(cfg.player.compat_video_render_mode.is_empty());
        assert_eq!(cfg.player.multistream_quality_profile, "auto");
        assert_eq!(cfg.player.multistream_custom_caps, [0, 720, 720, 480, 480]);
        assert!(!cfg.chat.auto_claim_drops_enabled);
        assert!(!cfg.ui.minimize_to_tray);
        assert!(!cfg.ui.launch_on_startup);
        assert!(!cfg.ui.dnd_fullscreen_notifs);
        assert!(cfg.ui.watch_stats_enabled);
        assert!(!cfg.ui.silent_updates);
        assert!(!cfg.ui.auto_update_background);
        assert!(!cfg.discord_rpc.enabled);
        assert_eq!(cfg.discord_rpc.activity_type, 3);
    }

    #[test]
    fn deserializing_missing_ui_flags_uses_expected_defaults() {
        let mut val = serde_json::to_value(AppConfig::default()).expect("serialize");
        let ui = val.get_mut("ui").and_then(|v| v.as_object_mut()).expect("ui obj");
        ui.remove("debug_logs_enabled");
        ui.remove("auto_check_updates");
        ui.remove("minimize_to_tray");
        ui.remove("launch_on_startup");
        ui.remove("dnd_fullscreen_notifs");
        ui.remove("watch_stats_enabled");
        ui.remove("silent_updates");
        ui.remove("auto_update_background");
        if let Some(p) = val.get_mut("player").and_then(|v| v.as_object_mut()) {
            p.remove("adaptive_live_speed");
            p.remove("adaptive_speed_max");
            p.remove("adaptive_speed_min");
            p.remove("buffer_preset");
            p.remove("last_selected_quality");
            p.remove("enhanced_sharpness");
            p.remove("native_fullscreen_mode");
            p.remove("compat_video_render");
            p.remove("compat_video_render_mode");
            p.remove("multistream_quality_profile");
            p.remove("multistream_custom_caps");
        }
        if let Some(c) = val.get_mut("chat").and_then(|v| v.as_object_mut()) {
            c.remove("auto_claim_drops_enabled");
            c.remove("height_px");
        }
        val.as_object_mut().expect("root obj").remove("discord_rpc");
        let parsed: AppConfig = serde_json::from_value(val).expect("deserialize");
        assert!(!parsed.ui.debug_logs_enabled);
        assert!(parsed.ui.auto_check_updates);
        assert!(!parsed.ui.minimize_to_tray);
        assert!(!parsed.ui.launch_on_startup);
        assert!(!parsed.ui.dnd_fullscreen_notifs);
        assert!(parsed.ui.watch_stats_enabled);
        assert!(!parsed.ui.silent_updates);
        assert!(!parsed.ui.auto_update_background);
        assert!(!parsed.player.adaptive_live_speed);
        assert!((parsed.player.adaptive_speed_max - 1.03).abs() < 1e-6);
        assert!((parsed.player.adaptive_speed_min - 0.97).abs() < 1e-6);
        assert_eq!(parsed.player.buffer_preset, "default");
        assert!(parsed.player.last_selected_quality.is_empty());
        assert!(!parsed.player.enhanced_sharpness);
        assert!(!parsed.player.native_fullscreen_mode);
        assert!(!parsed.player.compat_video_render);
        assert!(parsed.player.compat_video_render_mode.is_empty());
        assert_eq!(parsed.player.multistream_quality_profile, "auto");
        assert_eq!(parsed.player.multistream_custom_caps, [0, 720, 720, 480, 480]);
        assert!(!parsed.chat.auto_claim_drops_enabled);
        assert!((parsed.chat.height_px - 320.0).abs() < 1e-6);
        assert!(!parsed.discord_rpc.enabled);

        let mut bottom_val = serde_json::to_value(AppConfig::default()).expect("serialize");
        bottom_val["chat"]["placement"] = serde_json::Value::String("Bottom".to_string());
        let parsed_bottom: AppConfig = serde_json::from_value(bottom_val).expect("deserialize Bottom");
        assert_eq!(parsed_bottom.chat.placement, ChatPlacement::Bottom);
    }

    #[test]
    fn retired_swap_plus_config_auto_migrates_to_swap_without_affecting_other_modes() {
        let mut val = serde_json::to_value(AppConfig::default()).expect("serialize");
        val["adblock_mode"] = serde_json::Value::String("SwapPlus".to_string());
        let migrated: AppConfig = serde_json::from_value(val).expect("deserialize SwapPlus");
        assert_eq!(migrated.adblock_mode, AdblockMode::Swap);
        let reserialized = serde_json::to_value(&migrated).expect("re-serialize");
        assert_eq!(reserialized["adblock_mode"], "Swap");

        for (raw, expected) in [
            ("Swap", AdblockMode::Swap),
            ("Vod", AdblockMode::Vod),
            ("Proxy", AdblockMode::Proxy),
            ("Off", AdblockMode::Off),
        ] {
            let mode: AdblockMode = serde_json::from_str(&format!("\"{raw}\"")).expect("mode");
            assert_eq!(mode, expected);
        }
        assert_eq!(AdblockMode::all(), &[AdblockMode::Swap, AdblockMode::Vod, AdblockMode::Proxy, AdblockMode::Off]);
    }
}
