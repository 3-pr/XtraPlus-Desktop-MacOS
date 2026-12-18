use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Ad share medal from Twitch Guard (awarded after 30 minutes of watch time on a channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdShareMedal {
    /// Under 30 minutes watched — not enough data yet
    Unranked,
    /// 0% ads
    Trophy,
    /// <= 1.5% ads
    Gold,
    /// <= 3.5% ads
    Silver,
    /// <= 6.0% ads
    Bronze,
    /// > 6.0% ads
    Poop,
}

impl AdShareMedal {
    pub fn from_watch_and_ads(watch_ms: u64, ads_ms: u64) -> Self {
        if watch_ms < 30 * 60 * 1000 {
            return Self::Unranked;
        }
        if ads_ms == 0 {
            return Self::Trophy;
        }
        let pct = (ads_ms as f64 / watch_ms as f64) * 100.0;
        if pct <= 1.5 {
            Self::Gold
        } else if pct <= 3.5 {
            Self::Silver
        } else if pct <= 6.0 {
            Self::Bronze
        } else {
            Self::Poop
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Unranked => "—",
            Self::Trophy => "0% pub",
            Self::Gold => "Très peu",
            Self::Silver => "Modéré",
            Self::Bronze => "Fréquent",
            Self::Poop => "Très chargé",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StatsTotals {
    pub watch_time_ms: u64,
    pub bandwidth_bytes: u64,
    pub ads_blocked_breaks: u64,
    pub ad_pubs_blocked: u64,
    pub ads_blocked_ms: u64,
    pub chat_messages_sent: u64,
    pub streams_opened: u64,
    pub proxy_tests_run: u64,
    pub direct_playbacks_7d: u64,
    pub channel_points_claimed: u64,
    pub channel_points_chests: u64,
    pub dmca_audio_recovered_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StreamerStats {
    pub channel_login: String,
    pub channel_name: String,
    pub watch_ms: u64,
    pub bandwidth_bytes: u64,
    pub messages_sent: u64,
    pub ads_blocked_breaks: u64,
    pub ad_pubs_blocked: u64,
    pub ads_blocked_ms: u64,
    pub main_proxy: Option<String>,
    pub last_seen_ms: i64,
}

impl StreamerStats {
    pub fn ad_share_percent(&self) -> f64 {
        if self.watch_ms == 0 {
            0.0
        } else {
            (self.ads_blocked_ms as f64 / self.watch_ms as f64) * 100.0
        }
    }

    pub fn medal(&self) -> AdShareMedal {
        AdShareMedal::from_watch_and_ads(self.watch_ms, self.ads_blocked_ms)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyStats {
    pub id: String,
    pub name: String,
    pub region: String,
    pub usage_count: u64,
    pub success_count: u64,
    pub fail_count: u64,
    pub avg_latency_ms: u32,
    pub last_live_latency_ms: Option<u32>,
    pub score: u8,
    pub quarantined_until_ms: Option<i64>,
}

impl ProxyStats {
    pub fn success_rate(&self) -> f64 {
        let total = self.success_count + self.fail_count;
        if total == 0 {
            100.0
        } else {
            (self.success_count as f64 / total as f64) * 100.0
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdBreakRecord {
    pub timestamp_ms: i64,
    pub channel_login: String,
    pub duration_ms: u64,
    pub pubs_count: u32,
    pub midroll: bool,
    pub engine: String,
    pub quality: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchSession {
    pub start_ms: i64,
    pub end_ms: i64,
    pub duration_ms: u64,
    pub channel_login: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppLogEntry {
    pub timestamp_ms: i64,
    pub level: String,
    pub category: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SentChatMessage {
    pub id: i64,
    pub channel_login: String,
    pub message: String,
    pub sent_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CategoryStats {
    pub game_name: String,
    pub watch_ms: u64,
    pub last_seen_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StatsDashboardSnapshot {
    pub totals: StatsTotals,
    pub streamers: Vec<StreamerStats>,
    #[serde(default)]
    pub categories: Vec<CategoryStats>,
    pub proxies: Vec<ProxyStats>,
    pub recent_ad_breaks: Vec<AdBreakRecord>,
    pub recent_sessions: Vec<WatchSession>,
    /// Key: "YYYY-MM-DD" -> watch_ms
    pub daily_watch_ms: BTreeMap<String, u64>,
    /// Key: "YYYY-MM-DD" -> bandwidth_bytes
    pub daily_bandwidth_bytes: BTreeMap<String, u64>,
    /// Today's 24 hourly buckets (0..23 local/UTC) for smooth 24h Bezier curve
    #[serde(default)]
    pub hourly_watch_ms: [u64; 24],
    #[serde(default)]
    pub hourly_bandwidth_bytes: [u64; 24],
    /// 7 days (0=Mon..6=Sun) x 24 hours (0..23) -> watch_ms
    pub heatmap: [[u64; 24]; 7],
    pub longest_session: Option<WatchSession>,
    pub current_streak_days: u32,
    pub recent_logs: Vec<AppLogEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medal_thresholds_match_twitch_guard() {
        assert_eq!(AdShareMedal::from_watch_and_ads(10 * 60_000, 0), AdShareMedal::Unranked);
        assert_eq!(AdShareMedal::from_watch_and_ads(60 * 60_000, 0), AdShareMedal::Trophy);
        assert_eq!(AdShareMedal::from_watch_and_ads(60 * 60_000, 30_000), AdShareMedal::Gold);
        assert_eq!(AdShareMedal::from_watch_and_ads(60 * 60_000, 100_000), AdShareMedal::Silver);
        assert_eq!(AdShareMedal::from_watch_and_ads(60 * 60_000, 180_000), AdShareMedal::Bronze);
        assert_eq!(AdShareMedal::from_watch_and_ads(60 * 60_000, 300_000), AdShareMedal::Poop);
    }
}
