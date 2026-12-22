use anyhow::{anyhow, Context, Result};
use rand::Rng;
use reqwest::{header, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use url::Url;
use uuid::Uuid;
use xtra_core::*;

pub const GQL_URL: &str = "https://gql.twitch.tv/gql";
pub const WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
pub const ANDROID_CLIENT_ID: &str = "kd1unb4b3q4t58fwlpcbzcbnm76a8fp";
pub const DEVICE_AUTH_CLIENT_ID: &str = "ue6666qo983tsx6so1t0vnawi233wa";

static ANONYMOUS_BACKUP_DEVICE_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Stable session-scoped anonymous `X-Device-Id` for signed-out backup probes (exact Android
/// `TwitchApiHelper.getAnonymousBackupDeviceId()` / VAFT `SignedOutDeviceID` parity): created once
/// per app session instead of sending a brand-new unknown device ID on every probe.
pub fn anonymous_backup_device_id() -> &'static str {
    ANONYMOUS_BACKUP_DEVICE_ID.get_or_init(|| Uuid::new_v4().simple().to_string())
}

/// Generates a fresh 32-char hex Device-ID (called ONCE per install and persisted in `config.json`).
pub fn generate_persistent_device_id() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Exact Android `TwitchApiHelper.usesWebClientIdForPlatform(platform)` parity:
/// `web`, `ios`, `ps5`, and empty/other non-Android platforms use the Web Client-ID (`kimne78...`),
/// while `android` uses an Android Client-ID (`kd1unb...` or explicit `ue6666...` override).
pub fn uses_web_client_id_for_platform(platform: &str) -> bool {
    !platform.trim().eq_ignore_ascii_case("android")
}

#[derive(Debug, Clone)]
pub enum TwitchTarget {
    Channel(String),
    Vod { id: String, start_secs: u64 },
    Clip(String),
}

#[derive(Debug, Clone)]
pub struct PlaybackToken {
    pub signature: String,
    pub value: String,
    pub restricted_bitrates: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceCodeSession {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenValidation {
    pub client_id: String,
    pub login: String,
    pub user_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveDvrInfo {
    pub available: bool,
    pub video_id: String,
    pub duration_secs: u64,
    pub started_at: Option<String>,
    pub seek_previews_url: Option<String>,
    pub storyboard: Option<StoryboardSpec>,
    pub low_res_preview_url: Option<String>,
    #[serde(default)]
    pub direct_dvr_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VodCommentEmote {
    pub id: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VodChatComment {
    pub id: String,
    pub offset_ms: i64,
    pub timestamp_ms: i64,
    pub sender_id: String,
    pub sender_login: String,
    pub sender_display: String,
    pub color_rgb: [u8; 3],
    pub raw_color_rgb: [u8; 3],
    pub badges: Vec<String>,
    pub badge_pairs: Vec<(String, String)>,
    pub text: String,
    pub twitch_emotes: Vec<VodCommentEmote>,
    #[serde(default)]
    pub bits: u32,
    pub is_mod: bool,
    pub is_vip: bool,
    pub is_broadcaster: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VodCommentsPage {
    pub comments: Vec<VodChatComment>,
    pub next_cursor: Option<String>,
    /// Preserved as Option<bool> to match XtraPlus Android PR 1.4.19 (`hasNextPage != false`).
    pub has_next_page: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewedVodInfo {
    pub id: String,
    pub title: String,
    pub channel_id: String,
    pub channel_login: String,
    pub channel_name: String,
    pub avatar_url: String,
    pub game_name: String,
    pub thumbnail_url: String,
    pub created_at: String,
    pub duration_secs: u64,
    pub position_secs: u64,
    pub updated_at: String,
    pub broadcast_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoryboardSpec {
    pub base_url: String,
    pub images: Vec<String>,
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
    pub count: u32,
    pub interval_secs: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPanel {
    pub title: String,
    pub description: String,
    pub image_url: Option<String>,
    pub link_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SocialMediaLink {
    pub name: String,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelGoalInfo {
    pub id: String,
    pub description: String,
    pub current: u64,
    pub target: u64,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamPage {
    pub streams: Vec<StreamInfo>,
    pub cursor: Option<String>,
    pub has_next: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GamePage {
    pub games: Vec<GameInfo>,
    pub cursor: Option<String>,
    pub has_next: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoPage {
    pub videos: Vec<VideoInfo>,
    pub cursor: Option<String>,
    pub has_next: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipPage {
    pub clips: Vec<ClipInfo>,
    pub cursor: Option<String>,
    pub has_next: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchSuggestionItem {
    pub kind: String, // "channel" | "category"
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
    pub is_verified: bool,
    pub is_live: bool,
    pub game_name: String,
    #[serde(default)]
    pub stream_title: String,
    pub viewer_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelAboutInfo {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub description: String,
    pub avatar_url: String,
    pub followers_count: u64,
    pub panels: Vec<ChannelPanel>,
    #[serde(default)]
    pub social_medias: Vec<SocialMediaLink>,
    #[serde(default)]
    pub goals: Vec<ChannelGoalInfo>,
}

#[derive(Clone)]
pub struct TwitchClient {
    http: Client,
    /// Dedicated OkHttp-style client (exact XtraPlus Android User-Agent) for PlaybackAccessToken & Usher v2
    stream_http: Client,
    web_client_id: String,
    android_client_id: String,
    /// Persistent per-install `X-Device-Id` (exact Android `GQL_RECOMMENDATIONS_DEVICE_ID` parity)
    device_id: String,
    web_token: Option<String>,
    code_token: Option<String>,
}

impl TwitchClient {
    pub fn new(
        web_client_id: impl Into<String>,
        android_client_id: impl Into<String>,
    ) -> Result<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(6))
            .pool_max_idle_per_host(8)
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()?;

        let stream_http = Client::builder()
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(5))
            .pool_max_idle_per_host(12)
            .user_agent("okhttp/4.12.0")
            .build()?;

        Ok(Self {
            http,
            stream_http,
            web_client_id: web_client_id.into(),
            android_client_id: android_client_id.into(),
            device_id: anonymous_backup_device_id().to_string(),
            web_token: None,
            code_token: None,
        })
    }

    pub fn with_device_id(mut self, device_id: impl Into<String>) -> Self {
        let id = device_id.into().trim().to_string();
        if !id.is_empty() {
            self.device_id = id;
        }
        self
    }

    pub fn with_tokens(mut self, web_token: Option<String>, code_token: Option<String>) -> Self {
        self.web_token = web_token;
        self.code_token = code_token;
        self
    }

    pub fn http(&self) -> &Client {
        &self.http
    }

    pub fn stream_http(&self) -> &Client {
        &self.stream_http
    }

    pub fn web_client_id(&self) -> &str {
        &self.web_client_id
    }

    pub fn has_web_token(&self) -> bool {
        self.web_token
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    }

    pub fn has_code_token(&self) -> bool {
        self.code_token
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    }

    pub fn has_any_account_token(&self) -> bool {
        self.has_web_token() || self.has_code_token()
    }

    /// Exact Android `getStreamTokenHeaders(platform, includeAccountToken = true)` parity:
    /// `android` requires `code_token` (`DEVICE_AUTH_CLIENT_ID`), while non-Android (`web`, `ps4`, `ps5`, `ios`) requires `web_token`.
    pub fn has_account_token_for_platform(&self, platform: &str) -> bool {
        if uses_web_client_id_for_platform(platform) {
            self.has_web_token()
        } else {
            self.has_code_token()
        }
    }

    pub fn android_client_id(&self) -> &str {
        &self.android_client_id
    }

    async fn gql_post(
        &self,
        body: &Value,
        use_android: bool,
        auth_token: Option<&str>,
    ) -> Result<Value> {
        // Exact XtraPlus Android `getGQLHeaders` parity: NEVER attach a random X-Device-Id to standard GQL calls.
        self.gql_post_with_opts(body, use_android, auth_token, false)
            .await
    }

    async fn gql_post_with_opts(
        &self,
        body: &Value,
        use_android: bool,
        auth_token: Option<&str>,
        include_device_id: bool,
    ) -> Result<Value> {
        let client_id = if use_android {
            &self.android_client_id
        } else {
            &self.web_client_id
        };
        let mut req = self.http.post(GQL_URL).header("Client-ID", client_id);
        if include_device_id && !self.device_id.is_empty() {
            req = req.header("X-Device-Id", &self.device_id);
        }
        req = req.json(body);

        if let Some(tok) = auth_token {
            if !tok.is_empty() {
                req = req.header(header::AUTHORIZATION, format!("OAuth {tok}"));
            }
        }

        let resp = req.send().await.context("Twitch GQL request failed")?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!("Twitch GQL HTTP {}: {}", status, &text[..text.len().min(200)]));
        }
        let val: Value = serde_json::from_str(&text).context("Invalid Twitch GQL JSON")?;
        Ok(val)
    }

    pub async fn fetch_top_streams(
        &self,
        languages: &[String],
        limit: usize,
    ) -> Result<Vec<StreamInfo>> {
        self.fetch_top_streams_sorted(languages, "VIEWER_COUNT", limit).await
    }

    pub async fn fetch_top_streams_sorted(
        &self,
        languages: &[String],
        sort: &str,
        limit: usize,
    ) -> Result<Vec<StreamInfo>> {
        Ok(self
            .fetch_top_streams_page(languages, sort, limit, None)
            .await?
            .streams)
    }

    pub async fn fetch_top_streams_page(
        &self,
        languages: &[String],
        sort: &str,
        limit: usize,
        after: Option<&str>,
    ) -> Result<StreamPage> {
        let query = r#"
            query TopStreams($sort: StreamSort, $languages: [Language!], $first: Int, $after: Cursor) {
                streams(first: $first, after: $after, options: { sort: $sort, broadcasterLanguages: $languages }) {
                    edges {
                        cursor
                        node {
                            id
                            createdAt
                            previewImageURL(width: 440, height: 248)
                            viewersCount
                            freeformTags { name }
                            game { id displayName slug }
                            broadcaster {
                                id login displayName
                                profileImageURL(width: 150)
                                broadcastSettings { language title }
                            }
                        }
                    }
                    pageInfo { hasNextPage }
                }
            }
        "#;

        let clamped = limit.clamp(1, 30);
        let sort_val = match sort {
            "RELEVANCE" | "RECENT" | "VIEWER_COUNT" | "VIEWER_COUNT_ASC" => sort,
            _ => "VIEWER_COUNT",
        };
        let langs: Vec<String> = languages
            .iter()
            .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("all"))
            .map(|l| l.to_uppercase())
            .collect();
        let mut vars = serde_json::Map::new();
        vars.insert("sort".into(), json!(sort_val));
        vars.insert("first".into(), json!(clamped));
        if !langs.is_empty() {
            vars.insert("languages".into(), json!(langs));
        }
        if let Some(c) = after.filter(|s| !s.trim().is_empty()) {
            vars.insert("after".into(), json!(c));
        }

        let body = json!({ "query": query, "variables": Value::Object(vars) });
        // Android Client-ID avoids Twitch's Web `IntegrityCheckFailed` on cursor-paginated page 2+!
        let data = self.gql_post(&body, true, None).await?;
        let edges = &data["data"]["streams"]["edges"];
        let streams = parse_stream_edges(edges);
        let cursor = edges
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|e| e["cursor"].as_str())
            .map(String::from);
        let has_next = data["data"]["streams"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && cursor.is_some()
            && !streams.is_empty();
        xtra_core::diag::info(
            "BROWSE",
            format!(
                "TopStreams page: +{} streams · has_next={} · after={}",
                streams.len(),
                has_next,
                after.is_some()
            ),
        );
        Ok(StreamPage {
            streams,
            cursor,
            has_next,
        })
    }

    /// Fetches live streams filtered by an exact Twitch freeform tag (case-insensitive on Twitch GQL),
    /// with full cursor pagination matching twitch.tv/directory/all/tags/<tag>.
    pub async fn fetch_tag_streams_page(
        &self,
        tag: &str,
        sort: &str,
        limit: usize,
        after: Option<&str>,
    ) -> Result<StreamPage> {
        let clean_tag = tag.trim();
        if clean_tag.is_empty() {
            return Ok(StreamPage {
                streams: vec![],
                cursor: None,
                has_next: false,
            });
        }
        let query = r#"
            query TagStreams($sort: StreamSort, $tags: [String!], $first: Int, $after: Cursor) {
                streams(first: $first, after: $after, options: { sort: $sort, freeformTags: $tags }) {
                    edges {
                        cursor
                        node {
                            id
                            createdAt
                            previewImageURL(width: 440, height: 248)
                            viewersCount
                            freeformTags { name }
                            game { id displayName slug }
                            broadcaster {
                                id login displayName
                                profileImageURL(width: 150)
                                broadcastSettings { language title }
                            }
                        }
                    }
                    pageInfo { hasNextPage }
                }
            }
        "#;
        let clamped = limit.clamp(1, 30);
        let sort_val = match sort {
            "RELEVANCE" | "RECENT" | "VIEWER_COUNT" | "VIEWER_COUNT_ASC" => sort,
            _ => "VIEWER_COUNT",
        };
        let mut vars = serde_json::Map::new();
        vars.insert("sort".into(), json!(sort_val));
        vars.insert("tags".into(), json!([clean_tag]));
        vars.insert("first".into(), json!(clamped));
        if let Some(c) = after.filter(|s| !s.trim().is_empty()) {
            vars.insert("after".into(), json!(c));
        }
        let body = json!({ "query": query, "variables": Value::Object(vars) });
        let data = self.gql_post(&body, true, None).await?;
        let edges = &data["data"]["streams"]["edges"];
        let streams = parse_stream_edges(edges);
        let cursor = edges
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|e| e["cursor"].as_str())
            .map(String::from);
        let has_next = data["data"]["streams"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && cursor.is_some()
            && !streams.is_empty();
        Ok(StreamPage {
            streams,
            cursor,
            has_next,
        })
    }

    pub async fn fetch_top_games(&self, limit: usize) -> Result<Vec<GameInfo>> {
        Ok(self.fetch_top_games_page(limit, None).await?.games)
    }

    pub async fn fetch_top_games_page(
        &self,
        limit: usize,
        after: Option<&str>,
    ) -> Result<GamePage> {
        let query = r#"
            query TopGames($sort: GameSort, $first: Int, $after: Cursor) {
                games(first: $first, after: $after, options: { sort: $sort }) {
                    edges {
                        cursor
                        node {
                            id
                            displayName
                            slug
                            boxArtURL(width: 220, height: 294)
                            viewersCount
                            broadcastersCount
                            tags(tagType: CONTENT) { localizedName }
                        }
                    }
                    pageInfo { hasNextPage }
                }
            }
        "#;
        let mut vars = serde_json::Map::new();
        vars.insert("sort".into(), json!("VIEWER_COUNT"));
        vars.insert("first".into(), json!(limit.clamp(1, 48)));
        if let Some(c) = after.filter(|s| !s.trim().is_empty()) {
            vars.insert("after".into(), json!(c));
        }
        let body = json!({ "query": query, "variables": Value::Object(vars) });
        let data = self.gql_post(&body, true, None).await?;
        let mut out = Vec::new();
        let mut last_cursor = None;
        if let Some(edges) = data["data"]["games"]["edges"].as_array() {
            for e in edges {
                if let Some(c) = e["cursor"].as_str() {
                    last_cursor = Some(c.to_string());
                }
                let n = &e["node"];
                let Some(id) = n["id"].as_str() else { continue };
                let tags = n["tags"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|t| t["localizedName"].as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(GameInfo {
                    id: id.to_string(),
                    name: n["displayName"].as_str().unwrap_or("").to_string(),
                    slug: n["slug"].as_str().unwrap_or("").to_string(),
                    viewers_count: n["viewersCount"].as_u64().unwrap_or(0),
                    channels_count: n["broadcastersCount"].as_u64().unwrap_or(0),
                    box_art_url: n["boxArtURL"].as_str().unwrap_or("").to_string(),
                    tags,
                });
            }
        }
        let has_next = data["data"]["games"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && last_cursor.is_some()
            && !out.is_empty();
        xtra_core::diag::info(
            "BROWSE",
            format!(
                "TopGames page: +{} catégories · has_next={} · after={}",
                out.len(),
                has_next,
                after.is_some()
            ),
        );
        Ok(GamePage {
            games: out,
            cursor: last_cursor,
            has_next,
        })
    }

    pub async fn fetch_game_streams(
        &self,
        game_slug_or_name: &str,
        languages: &[String],
        limit: usize,
    ) -> Result<Vec<StreamInfo>> {
        self.fetch_game_streams_sorted(game_slug_or_name, languages, "VIEWER_COUNT", limit)
            .await
    }

    pub async fn fetch_game_streams_sorted(
        &self,
        game_slug_or_name: &str,
        languages: &[String],
        sort: &str,
        limit: usize,
    ) -> Result<Vec<StreamInfo>> {
        Ok(self
            .fetch_game_streams_page(game_slug_or_name, languages, sort, limit, None)
            .await?
            .streams)
    }

    pub async fn fetch_game_streams_page(
        &self,
        game_slug_or_name: &str,
        languages: &[String],
        sort: &str,
        limit: usize,
        after: Option<&str>,
    ) -> Result<StreamPage> {
        let query = r#"
            query GameStreams($name: String!, $sort: StreamSort, $languages: [Language!], $first: Int, $after: Cursor) {
                game(name: $name) {
                    streams(first: $first, after: $after, options: { sort: $sort, broadcasterLanguages: $languages }) {
                        edges {
                            cursor
                            node {
                                id
                                createdAt
                                previewImageURL(width: 440, height: 248)
                                viewersCount
                                freeformTags { name }
                                game { id displayName slug }
                                broadcaster {
                                    id login displayName
                                    profileImageURL(width: 150)
                                    broadcastSettings { language title }
                                }
                            }
                        }
                        pageInfo { hasNextPage }
                    }
                }
            }
        "#;
        let clamped = limit.clamp(1, 30);
        let sort_val = match sort {
            "RELEVANCE" | "RECENT" | "VIEWER_COUNT" | "VIEWER_COUNT_ASC" => sort,
            _ => "VIEWER_COUNT",
        };
        let langs: Vec<String> = languages
            .iter()
            .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("all"))
            .map(|l| l.to_uppercase())
            .collect();
        let mut vars = serde_json::Map::new();
        vars.insert("name".into(), json!(game_slug_or_name));
        vars.insert("sort".into(), json!(sort_val));
        vars.insert("first".into(), json!(clamped));
        if !langs.is_empty() {
            vars.insert("languages".into(), json!(langs));
        }
        if let Some(c) = after.filter(|s| !s.trim().is_empty()) {
            vars.insert("after".into(), json!(c));
        }
        let body = json!({ "query": query, "variables": Value::Object(vars) });
        let data = self.gql_post(&body, true, None).await?;
        let edges = &data["data"]["game"]["streams"]["edges"];
        let streams = parse_stream_edges(edges);
        let cursor = edges
            .as_array()
            .and_then(|arr| arr.last())
            .and_then(|e| e["cursor"].as_str())
            .map(String::from);
        let has_next = data["data"]["game"]["streams"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && cursor.is_some()
            && !streams.is_empty();
        xtra_core::diag::info(
            "BROWSE",
            format!(
                "GameStreams({game_slug_or_name}) page: +{} streams · has_next={} · after={}",
                streams.len(),
                has_next,
                after.is_some()
            ),
        );
        Ok(StreamPage {
            streams,
            cursor,
            has_next,
        })
    }

    pub async fn search_channels(&self, query_text: &str, limit: usize) -> Result<Vec<StreamInfo>> {
        let query = r#"
            query SearchChannels($query: String!, $first: Int) {
                searchUsers(userQuery: $query, first: $first) {
                    edges {
                        node {
                            id
                            login
                            displayName
                            profileImageURL(width: 150)
                            broadcastSettings { language title }
                            stream {
                                id
                                createdAt
                                viewersCount
                                previewImageURL(width: 440, height: 248)
                                freeformTags { name }
                                game { id displayName slug }
                            }
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "query": query_text, "first": limit }
        });
        let data = self.gql_post(&body, false, None).await?;
        let mut out = Vec::new();
        if let Some(edges) = data["data"]["searchUsers"]["edges"].as_array() {
            for e in edges {
                let u = &e["node"];
                let Some(login) = u["login"].as_str() else { continue };
                let st = &u["stream"];
                let is_live = !st.is_null();
                out.push(StreamInfo {
                    stream_id: st["id"].as_str().unwrap_or("").to_string(),
                    channel_id: u["id"].as_str().unwrap_or("").to_string(),
                    channel_login: login.to_string(),
                    channel_name: u["displayName"].as_str().unwrap_or(login).to_string(),
                    title: u["broadcastSettings"]["title"].as_str().unwrap_or("").to_string(),
                    game_id: st["game"]["id"].as_str().map(String::from),
                    game_name: st["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    viewer_count: st["viewersCount"].as_u64().unwrap_or(0),
                    started_at: st["createdAt"].as_str().map(String::from),
                    language: u["broadcastSettings"]["language"].as_str().unwrap_or("").to_string(),
                    thumbnail_url: st["previewImageURL"].as_str().unwrap_or("").to_string(),
                    avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
                    tags: parse_freeform_tags(st),
                    is_live,
                    costream_count: 0,
                    notifications_enabled: false,
                });
            }
        }
        Ok(out)
    }

    /// Fast Twitch-style search bar autocomplete (channels with verified partner badge + live status + categories).
    pub async fn search_suggestions(&self, query_text: &str) -> Result<Vec<SearchSuggestionItem>> {
        let trimmed = query_text.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let query = r#"
            query SearchSuggestionsFast($query: String!) {
                searchUsers(userQuery: $query, first: 7) {
                    edges {
                        node {
                            login
                            displayName
                            profileImageURL(width: 70)
                            roles { isPartner }
                            stream {
                                id
                                title
                                viewersCount
                                game { displayName }
                            }
                        }
                    }
                }
                searchCategories(query: $query, first: 2) {
                    edges {
                        node {
                            name
                            boxArtURL(width: 52, height: 72)
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "query": trimmed }
        });
        let data = self.gql_post(&body, false, None).await?;
        let mut channels = Vec::new();
        if let Some(edges) = data["data"]["searchUsers"]["edges"].as_array() {
            for e in edges {
                let u = &e["node"];
                let Some(login) = u["login"].as_str() else { continue };
                let st = &u["stream"];
                let is_live = !st.is_null();
                channels.push(SearchSuggestionItem {
                    kind: "channel".to_string(),
                    login: login.to_string(),
                    display_name: u["displayName"].as_str().unwrap_or(login).to_string(),
                    avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
                    is_verified: u["roles"]["isPartner"].as_bool().unwrap_or(false),
                    is_live,
                    game_name: st["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    stream_title: st["title"].as_str().unwrap_or("").trim().to_string(),
                    viewer_count: st["viewersCount"].as_u64().unwrap_or(0),
                });
            }
        }
        let mut out = channels;
        if let Some(edges) = data["data"]["searchCategories"]["edges"].as_array() {
            for e in edges {
                let n = &e["node"];
                let Some(name) = n["name"].as_str() else { continue };
                out.push(SearchSuggestionItem {
                    kind: "category".to_string(),
                    login: name.to_string(),
                    display_name: name.to_string(),
                    avatar_url: n["boxArtURL"].as_str().unwrap_or("").to_string(),
                    is_verified: false,
                    is_live: false,
                    game_name: String::new(),
                    stream_title: String::new(),
                    viewer_count: 0,
                });
            }
        }
        Ok(out)
    }

    pub async fn search_streams(&self, query_text: &str, limit: usize) -> Result<Vec<StreamInfo>> {
        let query = r#"
            query SearchStreams($query: String!, $first: Int) {
                searchStreams(userQuery: $query, first: $first) {
                    edges {
                        node {
                            id
                            createdAt
                            viewersCount
                            previewImageURL(width: 440, height: 248)
                            freeformTags { name }
                            game { id displayName slug }
                            broadcaster {
                                id login displayName
                                profileImageURL(width: 150)
                                broadcastSettings { language title }
                            }
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "query": query_text, "first": limit }
        });
        let data = self.gql_post(&body, false, None).await?;
        Ok(parse_stream_edges(&data["data"]["searchStreams"]["edges"]))
    }

    pub async fn search_categories(&self, query_text: &str, limit: usize) -> Result<Vec<GameInfo>> {
        let query = r#"
            query SearchGames($query: String!, $first: Int) {
                searchCategories(query: $query, first: $first) {
                    edges {
                        node {
                            id
                            displayName
                            slug
                            boxArtURL(width: 285, height: 380)
                            viewersCount
                            broadcastersCount
                            tags(tagType: CONTENT) { localizedName }
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "query": query_text, "first": limit }
        });
        let data = self.gql_post(&body, false, None).await?;
        let mut out = Vec::new();
        if let Some(edges) = data["data"]["searchCategories"]["edges"].as_array() {
            for e in edges {
                let n = &e["node"];
                let Some(id) = n["id"].as_str() else { continue };
                let tags = n["tags"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|t| t["localizedName"].as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                out.push(GameInfo {
                    id: id.to_string(),
                    name: n["displayName"].as_str().unwrap_or("").to_string(),
                    slug: n["slug"].as_str().unwrap_or("").to_string(),
                    viewers_count: n["viewersCount"].as_u64().unwrap_or(0),
                    channels_count: n["broadcastersCount"].as_u64().unwrap_or(0),
                    box_art_url: n["boxArtURL"].as_str().unwrap_or("").to_string(),
                    tags,
                });
            }
        }
        Ok(out)
    }

    pub async fn search_videos(&self, query_text: &str, limit: usize) -> Result<Vec<VideoInfo>> {
        let query = r#"
            query SearchVideos($query: String!, $first: Int) {
                searchFor(userQuery: $query, platform: "", target: { index: VOD, limit: $first }) {
                    videos {
                        items {
                            id
                            title
                            createdAt
                            lengthSeconds
                            viewCount
                            previewThumbnailURL(width: 440, height: 248)
                            animatedPreviewURL
                            game { displayName }
                            owner { id login displayName }
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "query": query_text, "first": limit }
        });
        let data = self.gql_post(&body, false, None).await?;
        let mut out = Vec::new();
        if let Some(items) = data["data"]["searchFor"]["videos"]["items"].as_array() {
            for n in items {
                let Some(id) = n["id"].as_str() else { continue };
                let owner = &n["owner"];
                let login = owner["login"].as_str().unwrap_or("").to_string();
                out.push(VideoInfo {
                    id: id.to_string(),
                    channel_id: owner["id"].as_str().unwrap_or("").to_string(),
                    channel_login: login.clone(),
                    channel_name: owner["displayName"].as_str().unwrap_or(&login).to_string(),
                    title: n["title"].as_str().unwrap_or("").to_string(),
                    game_name: n["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    length_seconds: n["lengthSeconds"].as_u64().unwrap_or(0),
                    view_count: n["viewCount"].as_u64().unwrap_or(0),
                    created_at: n["createdAt"].as_str().unwrap_or("").to_string(),
                    thumbnail_url: n["previewThumbnailURL"].as_str().unwrap_or("").to_string(),
                    seek_previews_url: n["animatedPreviewURL"].as_str().map(String::from),
                    animated_preview_url: n["animatedPreviewURL"].as_str().map(String::from),
                    is_sub_only: false,
                    resume_position_secs: 0,
                });
            }
        }
        Ok(out)
    }

    pub fn with_network_proxy(&self, proxy_url: &str, timeout_ms: u32) -> Result<Self> {
        let clean = proxy_url.trim();
        let full = if clean.contains("://") {
            clean.to_string()
        } else {
            format!("http://{clean}")
        };
        let proxy = reqwest::Proxy::all(&full).context("Invalid network proxy URL")?;
        let to = Duration::from_millis(timeout_ms.clamp(1000, 15_000) as u64);
        let stream_http = Client::builder()
            .proxy(proxy)
            .timeout(to)
            .connect_timeout(to)
            .user_agent("okhttp/4.12.0")
            .build()?;
        let mut cloned = self.clone();
        cloned.stream_http = stream_http;
        Ok(cloned)
    }

    pub async fn fetch_channel_live_status(&self, login: &str) -> Result<Option<StreamInfo>> {
        let clean = login.trim().to_lowercase();
        if clean.is_empty() {
            return Ok(None);
        }
        let list = self.fetch_users_streams(&[clean]).await?;
        Ok(list.into_iter().find(|s| s.is_live))
    }

    /// Exact XtraPlus Android `GraphQLRepository.fetchViewedVideos` parity:
    /// Fetches VOD watch history directly from the user's Twitch account and excludes
    /// currently-live recording archives (so live streams NEVER pollute Continue Watching!).
    pub async fn fetch_viewed_videos(
        &self,
        limit: usize,
        exclude_live_archives: bool,
    ) -> Result<Vec<ViewedVodInfo>> {
        let tok = self
            .web_token
            .as_deref()
            .or(self.code_token.as_deref())
            .ok_or_else(|| anyhow!("Not logged in"))?;
        let cid = if self.web_token.is_some() {
            &self.web_client_id
        } else {
            &self.android_client_id
        };
        let q_full = r#"query($limit: Int!) {
            currentUser {
                viewedVideos(first: $limit) {
                    edges {
                        history { position updatedAt }
                        node {
                            id title status broadcastType createdAt publishedAt lengthSeconds
                            previewThumbnailURL(width: 640, height: 360)
                            owner { id login displayName profileImageURL(width: 150) stream { id createdAt archiveVideo { id } } }
                            game { id displayName name }
                        }
                    }
                }
            }
        }"#;
        let q_compat = r#"query($limit: Int!) {
            currentUser {
                viewedVideos(first: $limit) {
                    edges {
                        history { position updatedAt }
                        node {
                            id title status broadcastType createdAt publishedAt lengthSeconds
                            previewThumbnailURL(width: 640, height: 360)
                            owner { id login displayName profileImageURL(width: 150) stream { id createdAt } }
                            game { id displayName name }
                        }
                    }
                }
            }
        }"#;

        let mut resp_data: Option<Value> = None;
        for q in [q_full, q_compat] {
            let body = json!({
                "query": q,
                "variables": { "limit": limit.clamp(1, 50) }
            });
            let resp = self
                .http
                .post(GQL_URL)
                .header("Client-Id", cid)
                .header(header::AUTHORIZATION, format!("OAuth {tok}"))
                .json(&body)
                .send()
                .await;
            if let Ok(r) = resp {
                if let Ok(v) = r.json::<Value>().await {
                    if v["data"]["currentUser"]["viewedVideos"].is_object() {
                        resp_data = Some(v);
                        break;
                    }
                }
            }
        }
        let Some(v) = resp_data else {
            return Ok(Vec::new());
        };
        let Some(edges) = v["data"]["currentUser"]["viewedVideos"]["edges"].as_array() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for edge in edges {
            let node = &edge["node"];
            let id = node["id"].as_str().unwrap_or("").trim().to_string();
            if id.is_empty() {
                continue;
            }
            let pos = edge["history"]["position"]
                .as_u64()
                .or_else(|| edge["history"]["position"].as_f64().map(|f| f.max(0.0) as u64))
                .unwrap_or(0);
            let dur = node["lengthSeconds"].as_u64().unwrap_or(0);
            if pos < 10 {
                continue;
            }
            if dur > 0 && pos >= ((dur as f64) * 0.96) as u64 {
                continue;
            }
            let status = node["status"].as_str().unwrap_or("");
            let owner = &node["owner"];
            let live_archive_id = owner["stream"]["archiveVideo"]["id"].as_str().unwrap_or("");
            let stream_started = owner["stream"]["createdAt"].as_str().unwrap_or("");
            let vod_created = node["createdAt"]
                .as_str()
                .or_else(|| node["publishedAt"].as_str())
                .unwrap_or("");
            let matches_live_start = !stream_started.is_empty()
                && !vod_created.is_empty()
                && chrono::DateTime::parse_from_rfc3339(stream_started)
                    .ok()
                    .zip(chrono::DateTime::parse_from_rfc3339(vod_created).ok())
                    .map(|(s, v)| (s.timestamp() - v.timestamp()).abs() <= 900)
                    .unwrap_or(false);
            let is_live_recording = status.eq_ignore_ascii_case("RECORDING")
                || (!live_archive_id.is_empty() && live_archive_id == id)
                || matches_live_start;
            if exclude_live_archives && is_live_recording {
                continue;
            }
            let login = owner["login"].as_str().unwrap_or("").to_string();
            let name = owner["displayName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&login)
                .to_string();
            out.push(ViewedVodInfo {
                id,
                title: node["title"].as_str().unwrap_or("").to_string(),
                channel_id: owner["id"].as_str().unwrap_or("").to_string(),
                channel_login: login,
                channel_name: name,
                avatar_url: owner["profileImageURL"].as_str().unwrap_or("").to_string(),
                game_name: node["game"]["displayName"]
                    .as_str()
                    .or_else(|| node["game"]["name"].as_str())
                    .unwrap_or("")
                    .to_string(),
                thumbnail_url: node["previewThumbnailURL"].as_str().unwrap_or("").to_string(),
                created_at: node["createdAt"]
                    .as_str()
                    .or_else(|| node["publishedAt"].as_str())
                    .unwrap_or("")
                    .to_string(),
                duration_secs: dur,
                position_secs: pos,
                updated_at: edge["history"]["updatedAt"].as_str().unwrap_or("").to_string(),
                broadcast_type: node["broadcastType"].as_str().unwrap_or("ARCHIVE").to_string(),
            });
        }
        Ok(out)
    }

    /// Exact XtraPlus Android `GraphQLRepository.updateViewedVideoPosition` parity:
    /// Syncs VOD playback position directly to the user's Twitch account (tries Web & Code tokens).
    pub async fn update_viewed_video_position(
        &self,
        video_id: &str,
        position_secs: u64,
    ) -> Result<bool> {
        let vid = video_id.trim();
        if vid.is_empty() {
            return Ok(false);
        }
        let mut candidates: Vec<(&str, &str)> = Vec::new();
        if let Some(t) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            candidates.push((t, &self.web_client_id));
        }
        if let Some(t) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            candidates.push((t, &self.android_client_id));
        }
        if candidates.is_empty() {
            return Ok(false);
        }

        for (tok, cid) in candidates {
            let uid_resp: Value = match self
                .http
                .post(GQL_URL)
                .header("Client-Id", cid)
                .header(header::AUTHORIZATION, format!("OAuth {tok}"))
                .json(&json!({ "query": "query { currentUser { id } }" }))
                .send()
                .await
            {
                Ok(r) => r.json().await.unwrap_or_default(),
                Err(_) => continue,
            };
            let user_id = uid_resp["data"]["currentUser"]["id"].as_str().unwrap_or("");
            if user_id.is_empty() {
                continue;
            }
            let body = json!({
                "operationName": "XtraUpdateUserViewedVideo",
                "query": "mutation XtraUpdateUserViewedVideo($input: UpdateUserViewedVideoInput!) { updateUserViewedVideo(input: $input) { video { id } } }",
                "variables": {
                    "input": {
                        "userID": user_id,
                        "videoID": vid,
                        "position": position_secs,
                        "videoType": "VOD"
                    }
                }
            });
            let Ok(r) = self
                .http
                .post(GQL_URL)
                .header("Client-Id", cid)
                .header(header::AUTHORIZATION, format!("OAuth {tok}"))
                .json(&body)
                .send()
                .await
            else {
                continue;
            };
            let resp: Value = r.json().await.unwrap_or_default();
            let has_err = resp["errors"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
            if !has_err && !resp["data"]["updateUserViewedVideo"].is_null() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Removes a VOD / Highlight from Twitch's "Continue Watching" history on Twitch servers:
    /// attempts Twitch's `deleteUserViewedVideo` mutation first and also resets `updateUserViewedVideo(position: 0)`
    /// across available tokens so the entry disappears across PC, Mobile & TV.
    pub async fn remove_viewed_video(&self, video_id: &str) -> Result<bool> {
        let vid = video_id.trim();
        if vid.is_empty() {
            return Ok(false);
        }
        let mut candidates: Vec<(&str, &str)> = Vec::new();
        if let Some(t) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            candidates.push((t, &self.web_client_id));
        }
        if let Some(t) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            candidates.push((t, &self.android_client_id));
        }
        if candidates.is_empty() {
            return Ok(false);
        }

        let mut any_ok = false;
        for (tok, cid) in candidates {
            let uid_resp: Value = match self
                .http
                .post(GQL_URL)
                .header("Client-Id", cid)
                .header(header::AUTHORIZATION, format!("OAuth {tok}"))
                .json(&json!({ "query": "query { currentUser { id } }" }))
                .send()
                .await
            {
                Ok(r) => r.json().await.unwrap_or_default(),
                Err(_) => continue,
            };
            let user_id = uid_resp["data"]["currentUser"]["id"].as_str().unwrap_or("");
            if user_id.is_empty() {
                continue;
            }

            // 1) Official Twitch `deleteUserViewedVideo` mutation
            let del_body = json!({
                "operationName": "XtraDeleteUserViewedVideo",
                "query": "mutation XtraDeleteUserViewedVideo($input: DeleteUserViewedVideoInput!) { deleteUserViewedVideo(input: $input) { error { code } } }",
                "variables": {
                    "input": {
                        "userID": user_id,
                        "videoID": vid
                    }
                }
            });
            if let Ok(r) = self
                .http
                .post(GQL_URL)
                .header("Client-Id", cid)
                .header(header::AUTHORIZATION, format!("OAuth {tok}"))
                .json(&del_body)
                .send()
                .await
            {
                let resp: Value = r.json().await.unwrap_or_default();
                let has_err = resp["errors"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
                if !has_err && !resp["data"]["deleteUserViewedVideo"].is_null() {
                    any_ok = true;
                }
            }

            // 2) Also reset resume position to 0 via `updateUserViewedVideo` (exact XtraPlus cross-device sync)
            let rst_body = json!({
                "operationName": "XtraUpdateUserViewedVideo",
                "query": "mutation XtraUpdateUserViewedVideo($input: UpdateUserViewedVideoInput!) { updateUserViewedVideo(input: $input) { video { id } } }",
                "variables": {
                    "input": {
                        "userID": user_id,
                        "videoID": vid,
                        "position": 0,
                        "videoType": "VOD"
                    }
                }
            });
            if let Ok(r) = self
                .http
                .post(GQL_URL)
                .header("Client-Id", cid)
                .header(header::AUTHORIZATION, format!("OAuth {tok}"))
                .json(&rst_body)
                .send()
                .await
            {
                let resp: Value = r.json().await.unwrap_or_default();
                let has_err = resp["errors"].as_array().map(|a| !a.is_empty()).unwrap_or(false);
                if !has_err && !resp["data"]["updateUserViewedVideo"].is_null() {
                    any_ok = true;
                }
            }
            if any_ok {
                break;
            }
        }
        xtra_core::diag::info(
            "VOD",
            format!("[{vid}] Suppression reprise VOD sur Twitch -> ok={any_ok}"),
        );
        Ok(any_ok)
    }

    pub async fn fetch_followed_live_streams(&self, limit: usize) -> Result<Vec<StreamInfo>> {
        let tok = self
            .web_token
            .as_deref()
            .or(self.code_token.as_deref())
            .ok_or_else(|| anyhow!("Not logged in"))?;
        let query = r#"
            query FollowedStreams($first: Int) {
                currentUser {
                    followedLiveUsers(first: $first) {
                        edges {
                            node {
                                id login displayName
                                profileImageURL(width: 150)
                                broadcastSettings { language title }
                                self {
                                    follower {
                                        notificationSettings { isEnabled }
                                    }
                                }
                                stream {
                                    id createdAt viewersCount
                                    previewImageURL(width: 440, height: 248)
                                    freeformTags { name }
                                    game { id displayName slug }
                                }
                            }
                        }
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "first": limit } });
        let data = self.gql_post(&body, false, Some(tok)).await?;
        let mut out = Vec::new();
        if let Some(edges) = data["data"]["currentUser"]["followedLiveUsers"]["edges"].as_array() {
            for e in edges {
                let u = &e["node"];
                let Some(login) = u["login"].as_str() else { continue };
                let st = &u["stream"];
                if st.is_null() {
                    continue;
                }
                out.push(StreamInfo {
                    stream_id: st["id"].as_str().unwrap_or("").to_string(),
                    channel_id: u["id"].as_str().unwrap_or("").to_string(),
                    channel_login: login.to_string(),
                    channel_name: u["displayName"].as_str().unwrap_or(login).to_string(),
                    title: u["broadcastSettings"]["title"].as_str().unwrap_or("").to_string(),
                    game_id: st["game"]["id"].as_str().map(String::from),
                    game_name: st["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    viewer_count: st["viewersCount"].as_u64().unwrap_or(0),
                    started_at: st["createdAt"].as_str().map(String::from),
                    language: u["broadcastSettings"]["language"].as_str().unwrap_or("").to_string(),
                    thumbnail_url: st["previewImageURL"].as_str().unwrap_or("").to_string(),
                    avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
                    tags: parse_freeform_tags(st),
                    is_live: true,
                    costream_count: 0,
                    notifications_enabled: u["self"]["follower"]["notificationSettings"]["isEnabled"]
                        .as_bool()
                        .unwrap_or(false),
                });
            }
        }
        Ok(out)
    }

    pub async fn fetch_users_streams(&self, logins: &[String]) -> Result<Vec<StreamInfo>> {
        if logins.is_empty() {
            return Ok(Vec::new());
        }
        let query = r#"
            query UsersStream($logins: [String!]) {
                users(logins: $logins) {
                    id
                    login
                    displayName
                    profileImageURL(width: 150)
                    broadcastSettings { language title }
                    stream {
                        id
                        createdAt
                        viewersCount
                        previewImageURL(width: 440, height: 248)
                        freeformTags { name }
                        game { id displayName slug }
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "logins": logins } });
        let data = self.gql_post(&body, false, None).await?;
        let mut out = Vec::new();
        if let Some(users) = data["data"]["users"].as_array() {
            for u in users {
                if u.is_null() {
                    continue;
                }
                let Some(login) = u["login"].as_str() else { continue };
                let st = &u["stream"];
                let is_live = !st.is_null();
                out.push(StreamInfo {
                    stream_id: st["id"].as_str().unwrap_or("").to_string(),
                    channel_id: u["id"].as_str().unwrap_or("").to_string(),
                    channel_login: login.to_string(),
                    channel_name: u["displayName"].as_str().unwrap_or(login).to_string(),
                    title: u["broadcastSettings"]["title"].as_str().unwrap_or("").to_string(),
                    game_id: st["game"]["id"].as_str().map(String::from),
                    game_name: st["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    viewer_count: st["viewersCount"].as_u64().unwrap_or(0),
                    started_at: st["createdAt"].as_str().map(String::from),
                    language: u["broadcastSettings"]["language"].as_str().unwrap_or("").to_string(),
                    thumbnail_url: st["previewImageURL"].as_str().unwrap_or("").to_string(),
                    avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
                    tags: parse_freeform_tags(st),
                    is_live,
                    costream_count: 0,
                    notifications_enabled: false,
                });
            }
        }
        Ok(out)
    }

    pub async fn fetch_channel_videos(&self, login: &str, limit: usize) -> Result<Vec<VideoInfo>> {
        self.fetch_channel_videos_filtered(login, "ARCHIVE", "TIME", limit)
            .await
    }

    pub async fn fetch_channel_videos_filtered(
        &self,
        login: &str,
        broadcast_type: &str,
        sort: &str,
        limit: usize,
    ) -> Result<Vec<VideoInfo>> {
        Ok(self
            .fetch_channel_videos_page(login, broadcast_type, sort, limit, None)
            .await?
            .videos)
    }

    pub async fn fetch_channel_videos_page(
        &self,
        login: &str,
        broadcast_type: &str,
        sort: &str,
        limit: usize,
        after: Option<&str>,
    ) -> Result<VideoPage> {
        let query = r#"
            query UserVideos($login: String!, $first: Int, $after: Cursor, $type: BroadcastType, $sort: VideoSort) {
                user(login: $login) {
                    id
                    login
                    displayName
                    videos(first: $first, after: $after, sort: $sort, type: $type) {
                        edges {
                            cursor
                            node {
                                id
                                title
                                createdAt
                                lengthSeconds
                                viewCount
                                previewThumbnailURL(width: 440, height: 248)
                                seekPreviewsURL
                                animatedPreviewURL
                                game { displayName }
                            }
                        }
                        pageInfo { hasNextPage }
                    }
                }
            }
        "#;
        let btype = match broadcast_type {
            "ARCHIVE" | "HIGHLIGHT" | "UPLOAD" => broadcast_type,
            _ => "ARCHIVE",
        };
        let sort_val = match sort {
            "VIEWS" | "TIME" => sort,
            _ => "TIME",
        };
        let mut vars = serde_json::Map::new();
        vars.insert("login".into(), json!(login.to_lowercase()));
        vars.insert("first".into(), json!(limit.clamp(1, 30)));
        vars.insert("type".into(), json!(btype));
        vars.insert("sort".into(), json!(sort_val));
        if let Some(c) = after.filter(|s| !s.trim().is_empty()) {
            vars.insert("after".into(), json!(c));
        }
        let body = json!({ "query": query, "variables": Value::Object(vars) });
        let data = self.gql_post(&body, true, None).await?;
        let user = &data["data"]["user"];
        let ch_id = user["id"].as_str().unwrap_or("").to_string();
        let ch_login = user["login"].as_str().unwrap_or(login).to_string();
        let ch_name = user["displayName"].as_str().unwrap_or(&ch_login).to_string();

        let mut out = Vec::new();
        let mut last_cursor = None;
        if let Some(edges) = user["videos"]["edges"].as_array() {
            for e in edges {
                if let Some(c) = e["cursor"].as_str().filter(|s| !s.is_empty()) {
                    last_cursor = Some(c.to_string());
                }
                let n = &e["node"];
                let Some(id) = n["id"].as_str() else { continue };
                out.push(VideoInfo {
                    id: id.to_string(),
                    channel_id: ch_id.clone(),
                    channel_login: ch_login.clone(),
                    channel_name: ch_name.clone(),
                    title: n["title"].as_str().unwrap_or("").to_string(),
                    game_name: n["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    length_seconds: n["lengthSeconds"].as_u64().unwrap_or(0),
                    view_count: n["viewCount"].as_u64().unwrap_or(0),
                    created_at: n["createdAt"].as_str().unwrap_or("").to_string(),
                    thumbnail_url: n["previewThumbnailURL"].as_str().unwrap_or("").to_string(),
                    seek_previews_url: n["seekPreviewsURL"]
                        .as_str()
                        .or_else(|| n["animatedPreviewURL"].as_str())
                        .map(String::from),
                    animated_preview_url: n["animatedPreviewURL"].as_str().map(String::from),
                    is_sub_only: false,
                    resume_position_secs: 0,
                });
            }
        }
        let has_next = user["videos"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && last_cursor.is_some()
            && !out.is_empty();
        xtra_core::diag::info(
            "BROWSE",
            format!(
                "[{ch_login}] Videos({btype}) page: +{} · has_next={} · after={}",
                out.len(),
                has_next,
                after.is_some()
            ),
        );
        Ok(VideoPage {
            videos: out,
            cursor: last_cursor,
            has_next,
        })
    }

    pub async fn fetch_channel_clips(
        &self,
        login: &str,
        filter: &str,
        limit: usize,
    ) -> Result<Vec<ClipInfo>> {
        Ok(self
            .fetch_channel_clips_page(login, filter, limit, None)
            .await?
            .clips)
    }

    pub async fn fetch_channel_clips_page(
        &self,
        login: &str,
        filter: &str,
        limit: usize,
        after: Option<&str>,
    ) -> Result<ClipPage> {
        let query = r#"
            query UserClips($login: String!, $first: Int, $after: Cursor, $filter: ClipsFilter) {
                user(login: $login) {
                    login
                    displayName
                    clips(first: $first, after: $after, criteria: { filter: $filter }) {
                        edges {
                            cursor
                            node {
                                slug
                                title
                                viewCount
                                durationSeconds
                                thumbnailURL
                                createdAt
                                game { displayName }
                            }
                        }
                        pageInfo { hasNextPage }
                    }
                }
            }
        "#;
        let f_val = match filter {
            "LAST_DAY" | "LAST_WEEK" | "LAST_MONTH" | "ALL_TIME" => filter,
            _ => "LAST_WEEK",
        };
        let mut vars = serde_json::Map::new();
        vars.insert("login".into(), json!(login.to_lowercase()));
        vars.insert("first".into(), json!(limit.clamp(1, 30)));
        vars.insert("filter".into(), json!(f_val));
        if let Some(c) = after.filter(|s| !s.trim().is_empty()) {
            vars.insert("after".into(), json!(c));
        }
        let body = json!({ "query": query, "variables": Value::Object(vars) });
        let data = self.gql_post(&body, true, None).await?;
        let user = &data["data"]["user"];
        let b_login = user["login"].as_str().unwrap_or(login).to_string();
        let b_name = user["displayName"].as_str().unwrap_or(&b_login).to_string();
        let mut out = Vec::new();
        let mut last_cursor = None;
        if let Some(edges) = user["clips"]["edges"].as_array() {
            for e in edges {
                if let Some(c) = e["cursor"].as_str().filter(|s| !s.is_empty()) {
                    last_cursor = Some(c.to_string());
                }
                let n = &e["node"];
                let Some(slug) = n["slug"].as_str() else { continue };
                out.push(ClipInfo {
                    slug: slug.to_string(),
                    title: n["title"].as_str().unwrap_or("").to_string(),
                    broadcaster_login: b_login.clone(),
                    broadcaster_name: b_name.clone(),
                    game_name: n["game"]["displayName"].as_str().unwrap_or("").to_string(),
                    view_count: n["viewCount"].as_u64().unwrap_or(0),
                    duration_seconds: n["durationSeconds"].as_u64().unwrap_or(0) as u32,
                    thumbnail_url: n["thumbnailURL"].as_str().unwrap_or("").to_string(),
                    created_at: n["createdAt"].as_str().unwrap_or("").to_string(),
                    video_url: None,
                });
            }
        }
        let has_next = user["clips"]["pageInfo"]["hasNextPage"]
            .as_bool()
            .unwrap_or(false)
            && last_cursor.is_some()
            && !out.is_empty();
        xtra_core::diag::info(
            "BROWSE",
            format!(
                "[{b_login}] Clips({f_val}) page: +{} · has_next={} · after={}",
                out.len(),
                has_next,
                after.is_some()
            ),
        );
        Ok(ClipPage {
            clips: out,
            cursor: last_cursor,
            has_next,
        })
    }

    pub async fn resolve_clip_video_url(&self, slug: &str) -> Result<String> {
        let query = r#"
            query ClipAccess($slug: ID!) {
                clip(slug: $slug) {
                    playbackAccessToken(params: { platform: "web", playerType: "site" }) {
                        signature
                        value
                    }
                    videoQualities {
                        quality
                        sourceURL
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "slug": slug } });
        let data = self.gql_post(&body, false, None).await?;
        let clip = &data["data"]["clip"];
        let sig = clip["playbackAccessToken"]["signature"]
            .as_str()
            .ok_or_else(|| anyhow!("Missing clip signature"))?;
        let val = clip["playbackAccessToken"]["value"]
            .as_str()
            .ok_or_else(|| anyhow!("Missing clip token"))?;
        let src = clip["videoQualities"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|q| q["sourceURL"].as_str())
            .ok_or_else(|| anyhow!("No clip quality URL"))?;
        let mut url = Url::parse(src)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("sig", sig);
            q.append_pair("token", val);
        }
        Ok(url.to_string())
    }

    /// Real Twitch Follow / Unfollow GraphQL persisted mutation (exact XtraPlus Android parity).
    /// Prefers Android TV `code_token` via `mutation_auth()` so Twitch does not reject with IntegrityCheckFailed.
    pub async fn set_follow_channel(&self, channel_id: &str, follow: bool) -> Result<bool> {
        let Some((tok, use_android)) = self.mutation_auth() else {
            xtra_core::diag::warn(
                "APP",
                format!("[follow] Non connecté — action {} locale uniquement (cid={channel_id})", if follow { "follow" } else { "unfollow" }),
            );
            return Ok(false);
        };
        if channel_id.is_empty() {
            return Err(anyhow!("Twitch channel ID not found"));
        }
        let body = if follow {
            json!({
                "operationName": "FollowButton_FollowUser",
                "variables": {
                    "input": {
                        "disableNotifications": false,
                        "targetID": channel_id
                    }
                },
                "extensions": {
                    "persistedQuery": {
                        "version": 1,
                        "sha256Hash": "800e7346bdf7e5278a3c1d3f21b2b56e2639928f86815677a7126b093b2fdd08"
                    }
                }
            })
        } else {
            json!({
                "operationName": "FollowButton_UnfollowUser",
                "variables": {
                    "input": {
                        "targetID": channel_id
                    }
                },
                "extensions": {
                    "persistedQuery": {
                        "version": 1,
                        "sha256Hash": "f7dae976ebf41c755ae2d758546bfd176b4eeb856656098bb40e0a672ca0d880"
                    }
                }
            })
        };
        let data = self.gql_post(&body, use_android, Some(tok)).await?;
        let action = if follow { "follow" } else { "unfollow" };
        if let Some(errs) = data["errors"].as_array().filter(|a| !a.is_empty()) {
            let msg = errs
                .first()
                .and_then(|e| e["message"].as_str())
                .unwrap_or("Twitch GraphQL error");
            xtra_core::diag::warn(
                "APP",
                format!("[follow] Échec {action} Twitch (cid={channel_id} · android={use_android}): {msg}"),
            );
            return Err(anyhow!("Twitch rejected ({action}): {msg}"));
        }
        if follow {
            if let Some(code) = data["data"]["followUser"]["error"]["code"].as_str().filter(|s| !s.is_empty()) {
                xtra_core::diag::warn(
                    "APP",
                    format!("[follow] Échec follow Twitch (cid={channel_id} · android={use_android}): {code}"),
                );
                return Err(anyhow!("Twitch rejected (follow): {code}"));
            }
        }
        xtra_core::diag::info(
            "APP",
            format!("[follow] {action} synchronisé sur Twitch (cid={channel_id} · android={use_android})"),
        );
        Ok(true)
    }

    /// Exact XtraPlus Android `PlayerRepository.loadStreamPlaybackAccessToken` using Twitch's
    /// official `PlaybackAccessToken` persistedQuery + OkHttp UA + automatic anonymous fallback on `forbidden:true`.
    pub async fn fetch_stream_playback_token(
        &self,
        channel_login: &str,
        platform: &str,
        player_type: &str,
        use_android_client: bool,
        include_account_token: bool,
    ) -> Result<PlaybackToken> {
        self.fetch_stream_playback_token_ex(
            channel_login,
            platform,
            player_type,
            use_android_client,
            include_account_token,
            None,
            None,
        )
        .await
    }

    /// Extended PlaybackAccessToken fetcher supporting:
    /// - Exact `TwitchApiHelper.kt` Client-ID <-> platform & OAuth separation
    /// - Explicit `client_id_override` (e.g. `ANDROID_CLIENT_ID` `kd1unb...` or `DEVICE_AUTH_CLIENT_ID` `ue6666...`)
    /// - `device_id_override`: `None` on primary streams (no random `X-Device-Id`), `Some(anonymous_backup_device_id())`
    ///   on anonymous backup probes (VAFT `SignedOutDeviceID` parity).
    pub async fn fetch_stream_playback_token_ex(
        &self,
        channel_login: &str,
        platform: &str,
        player_type: &str,
        use_android_client: bool,
        include_account_token: bool,
        client_id_override: Option<&str>,
        device_id_override: Option<&str>,
    ) -> Result<PlaybackToken> {
        let is_android = use_android_client || !uses_web_client_id_for_platform(platform);
        let mut effective_client_id = client_id_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if is_android {
                self.android_client_id.as_str()
            } else {
                self.web_client_id.as_str()
            });

        // Exact XtraPlus TwitchApiHelper.kt:232-244 & 372-383 parity:
        // - Web client (`kimne78...`): ONLY `web_token` (NEVER `code_token`, which belongs to `ue6666...` -> HTTP 401!)
        // - Android client: ONLY `code_token` paired with `DEVICE_AUTH_CLIENT_ID` (`ue6666...`) — NEVER `web_token`!
        let tok = if include_account_token {
            if is_android || effective_client_id == DEVICE_AUTH_CLIENT_ID {
                let code = self.code_token.as_deref().filter(|s| !s.is_empty());
                if code.is_some() && effective_client_id != DEVICE_AUTH_CLIENT_ID {
                    effective_client_id = DEVICE_AUTH_CLIENT_ID;
                }
                code
            } else {
                self.web_token.as_deref().filter(|s| !s.is_empty())
            }
        } else {
            None
        };

        let first = self
            .fetch_stream_playback_token_inner(
                channel_login,
                platform,
                player_type,
                effective_client_id,
                tok,
                device_id_override,
            )
            .await?;

        // Exact XtraPlus PlayerRepository.kt:104 — if authenticated token came back `forbidden:true`, retry anonymously!
        if tok.is_some() && first.value.contains("\"forbidden\":true") {
            let anon_cid = client_id_override
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(if is_android {
                    self.android_client_id.as_str()
                } else {
                    self.web_client_id.as_str()
                });
            if let Ok(anon) = self
                .fetch_stream_playback_token_inner(
                    channel_login,
                    platform,
                    player_type,
                    anon_cid,
                    None,
                    device_id_override,
                )
                .await
            {
                return Ok(anon);
            }
        }
        Ok(first)
    }

    async fn fetch_stream_playback_token_inner(
        &self,
        channel_login: &str,
        platform: &str,
        player_type: &str,
        client_id: &str,
        auth_token: Option<&str>,
        device_id_override: Option<&str>,
    ) -> Result<PlaybackToken> {
        let login = channel_login.trim().to_lowercase();
        let effective_device_id = device_id_override.map(str::trim).filter(|s| !s.is_empty());

        // 1. Primary path: exact XtraPlus persistedQuery (`PlaybackAccessToken`)
        let persisted_body = json!({
            "operationName": "PlaybackAccessToken",
            "variables": {
                "isLive": true,
                "login": login,
                "isVod": false,
                "vodID": "",
                "playerType": player_type,
                "platform": platform,
            },
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "ed230aa1e33e07eebb8928504583da78a5173989fadfb1ac94be06a04f3cdbe9"
                }
            }
        });

        let mut req = self
            .stream_http
            .post(GQL_URL)
            .header("Client-Id", client_id)
            .json(&persisted_body);
        if let Some(did) = effective_device_id {
            req = req.header("X-Device-Id", did);
        }
        if let Some(t) = auth_token.filter(|s| !s.is_empty()) {
            req = req.header(header::AUTHORIZATION, format!("OAuth {t}"));
        }

        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                if let Ok(data) = resp.json::<Value>().await {
                    let access = &data["data"]["streamPlaybackAccessToken"];
                    if let (Some(sig), Some(val)) =
                        (access["signature"].as_str(), access["value"].as_str())
                    {
                        if !sig.is_empty() && !val.is_empty() {
                            return Ok(PlaybackToken {
                                signature: sig.to_string(),
                                value: val.to_string(),
                                restricted_bitrates: Vec::new(),
                            });
                        }
                    }
                }
            }
        }

        // 2. Fallback path: full inline query (exact XtraPlus PlayerRepository.kt:280 fallback)
        let query = r#"
            query StreamPlaybackAccessToken($login: String!, $platform: String!, $playerType: String!) {
                streamPlaybackAccessToken(channelName: $login, params: { platform: $platform, playerType: $playerType }) {
                    signature
                    value
                }
            }
        "#;
        let fallback_body = json!({
            "query": query,
            "variables": {
                "login": login,
                "platform": platform,
                "playerType": player_type,
            }
        });
        let mut req2 = self
            .stream_http
            .post(GQL_URL)
            .header("Client-Id", client_id)
            .json(&fallback_body);
        if let Some(did) = effective_device_id {
            req2 = req2.header("X-Device-Id", did);
        }
        if let Some(t) = auth_token.filter(|s| !s.is_empty()) {
            req2 = req2.header(header::AUTHORIZATION, format!("OAuth {t}"));
        }
        let resp2 = req2.send().await.context("Twitch GQL PlaybackAccessToken failed")?;
        let data: Value = resp2.json().await.context("Invalid PlaybackAccessToken JSON")?;
        let access = &data["data"]["streamPlaybackAccessToken"];
        let signature = access["signature"]
            .as_str()
            .ok_or_else(|| anyhow!("No playback signature returned for {channel_login}"))?
            .to_string();
        let value = access["value"]
            .as_str()
            .ok_or_else(|| anyhow!("No playback token value returned for {channel_login}"))?
            .to_string();

        Ok(PlaybackToken {
            signature,
            value,
            restricted_bitrates: Vec::new(),
        })
    }

    /// Fetches minimal live stream metadata `(stream_id, created_at_iso, created_at_epoch_secs)`
    /// used by `Adblock (VOD)` to compute exact CloudFront `index-dvr.m3u8` SHA-1 URLs.
    pub async fn fetch_live_stream_meta(&self, channel_login: &str) -> Result<Option<(String, String, i64)>> {
        let query = r#"
            query LiveStreamMeta($login: String!) {
                user(login: $login) {
                    stream {
                        id
                        createdAt
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "login": channel_login.trim().to_lowercase() }
        });
        let data = self.gql_post(&body, false, None).await?;
        let stream = &data["data"]["user"]["stream"];
        if stream.is_null() {
            return Ok(None);
        }
        let id = stream["id"].as_str().unwrap_or("").trim().to_string();
        let created_at = stream["createdAt"].as_str().unwrap_or("").trim().to_string();
        if id.is_empty() || created_at.is_empty() {
            return Ok(None);
        }
        let secs = chrono::DateTime::parse_from_rfc3339(&created_at)
            .map(|dt| dt.timestamp())
            .unwrap_or(0);
        if secs <= 0 {
            return Ok(None);
        }
        Ok(Some((id, created_at, secs)))
    }

    /// Exact XtraPlus Android `PlayerRepository.loadStreamPlaylistUrl` Usher v2 URL builder!
    pub fn build_usher_live_url(
        channel_login: &str,
        token: &PlaybackToken,
        supported_codecs: &str,
        platform: &str,
    ) -> Result<String> {
        Self::build_usher_live_url_with_session(
            channel_login,
            token,
            supported_codecs,
            platform,
            true,
            false,
        )
    }

    /// Usher v2 URL builder for Swap backups & hover previews: appends a fresh isolated
    /// `play_session_id` so Twitch never ties the backup stream to the ad-targeted main session.
    pub fn build_usher_backup_live_url(
        channel_login: &str,
        token: &PlaybackToken,
        supported_codecs: &str,
        platform: &str,
    ) -> Result<String> {
        Self::build_usher_live_url_with_session(
            channel_login,
            token,
            supported_codecs,
            platform,
            true,
            true,
        )
    }

    pub fn build_usher_live_url_with_latency(
        channel_login: &str,
        token: &PlaybackToken,
        supported_codecs: &str,
        platform: &str,
        fast_bread: bool,
    ) -> Result<String> {
        Self::build_usher_live_url_with_session(
            channel_login,
            token,
            supported_codecs,
            platform,
            fast_bread,
            false,
        )
    }

    pub fn build_usher_live_url_with_session(
        channel_login: &str,
        token: &PlaybackToken,
        supported_codecs: &str,
        platform: &str,
        fast_bread: bool,
        fresh_play_session: bool,
    ) -> Result<String> {
        let mut url = Url::parse(&format!(
            "https://usher.ttvnw.net/api/v2/channel/hls/{}.m3u8",
            channel_login.to_lowercase()
        ))?;
        let p: u32 = rand::thread_rng().gen_range(100_000..9_999_999);
        let session_id = if fresh_play_session {
            Some(Uuid::new_v4().simple().to_string())
        } else {
            None
        };
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("allow_source", "true");
            q.append_pair("allow_audio_only", "true");
            q.append_pair("fast_bread", if fast_bread { "true" } else { "false" });
            q.append_pair("include_unavailable", "true");
            q.append_pair("multigroup_video", "false");
            q.append_pair("p", &p.to_string());
            if let Some(ref sid) = session_id {
                q.append_pair("play_session_id", sid);
            }
            q.append_pair("platform", platform);
            q.append_pair("playlist_include_framerate", "true");
            q.append_pair("sig", &token.signature);
            if !supported_codecs.is_empty() {
                q.append_pair("supported_codecs", supported_codecs);
            }
            q.append_pair("token", &token.value);
        }
        Ok(url.to_string())
    }

    pub async fn fetch_video_playback_token(
        &self,
        video_id: &str,
        include_account_token: bool,
    ) -> Result<PlaybackToken> {
        self.fetch_video_playback_token_for_platform(video_id, "web", include_account_token)
            .await
    }

    pub async fn fetch_video_playback_token_for_platform(
        &self,
        video_id: &str,
        platform: &str,
        include_account_token: bool,
    ) -> Result<PlaybackToken> {
        let query = r#"
            query VideoPlaybackAccessToken($id: ID!, $platform: String!, $playerType: String!) {
                videoPlaybackAccessToken(id: $id, params: { platform: $platform, playerType: $playerType }) {
                    signature
                    value
                }
            }
        "#;
        let clean_platform = if platform.trim().is_empty() {
            "web"
        } else {
            platform.trim()
        };
        let body = json!({
            "query": query,
            "variables": { "id": video_id, "platform": clean_platform, "playerType": "site" }
        });
        let (use_android, tok) = if !include_account_token {
            (false, None)
        } else if clean_platform.eq_ignore_ascii_case("android") {
            if let Some(ct) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
                (true, Some(ct))
            } else {
                (false, self.web_token.as_deref().filter(|s| !s.is_empty()))
            }
        } else {
            (
                false,
                self.web_token
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| self.code_token.as_deref().filter(|s| !s.is_empty())),
            )
        };
        // IMPORTANT: Omit random `X-Device-Id` on VOD playback tokens — Twitch Usher hashes
        // `device_id` on `platform=web` to A/B-route requests to `elastic-weaver` (`weaver_cluster`),
        // which serves progressive 30s IVS event manifests instead of complete CloudFront VOD playlists!
        let data = self
            .gql_post_with_opts(&body, use_android, tok, false)
            .await?;
        let access = &data["data"]["videoPlaybackAccessToken"];
        let signature = access["signature"]
            .as_str()
            .ok_or_else(|| anyhow!("No VOD signature for {video_id}"))?
            .to_string();
        let value = access["value"]
            .as_str()
            .ok_or_else(|| anyhow!("No VOD token for {video_id}"))?
            .to_string();

        let restricted_bitrates = serde_json::from_str::<Value>(&value)
            .ok()
            .and_then(|v| {
                v["chansub"]["restricted_bitrates"].as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
            })
            .unwrap_or_default();

        Ok(PlaybackToken {
            signature,
            value,
            restricted_bitrates,
        })
    }

    pub fn build_usher_vod_url(
        video_id: &str,
        token: &PlaybackToken,
        supported_codecs: &str,
    ) -> Result<String> {
        Self::build_usher_vod_url_for_platform(video_id, token, supported_codecs, "web")
    }

    pub fn build_usher_vod_url_for_platform(
        video_id: &str,
        token: &PlaybackToken,
        supported_codecs: &str,
        platform: &str,
    ) -> Result<String> {
        let mut url = Url::parse(&format!("https://usher.ttvnw.net/vod/v2/{video_id}.m3u8"))?;
        let p: u32 = rand::thread_rng().gen_range(100_000..9_999_999);
        let clean_platform = if platform.trim().is_empty() {
            "web"
        } else {
            platform.trim()
        };
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("allow_source", "true");
            q.append_pair("allow_audio_only", "true");
            q.append_pair("include_unavailable", "true");
            q.append_pair("p", &p.to_string());
            q.append_pair("platform", clean_platform);
            q.append_pair("playlist_include_framerate", "true");
            if !clean_platform.eq_ignore_ascii_case("android") {
                q.append_pair("player_backend", "mediaplayer");
            }
            q.append_pair("sig", &token.signature);
            let codecs = if supported_codecs.trim().is_empty() {
                "av1,h265,h264"
            } else {
                supported_codecs.trim()
            };
            q.append_pair("supported_codecs", codecs);
            q.append_pair("token", &token.value);
        }
        Ok(url.to_string())
    }

    /// Batched aliased GraphQL check for sub-only VODs (up to 15 VODs in 1 request, ported from TvSubOnlyVodCache).
    pub async fn fetch_sub_only_vod_batch(&self, video_ids: &[String]) -> Result<HashMap<String, bool>> {
        let mut out = HashMap::new();
        if video_ids.is_empty() {
            return Ok(out);
        }
        let mut fields = String::new();
        for id in video_ids.iter().take(15) {
            if id.chars().all(|c| c.is_ascii_digit()) {
                fields.push_str(&format!(
                    "v{id}: videoPlaybackAccessToken(id: \"{id}\", params: {{ platform: \"web\", playerType: \"site\" }}) {{ value }}\n"
                ));
            }
        }
        if fields.is_empty() {
            return Ok(out);
        }
        let body = json!({ "query": format!("query {{ {fields} }}") });
        let data = self.gql_post(&body, false, None).await?;
        if let Some(obj) = data["data"].as_object() {
            for (k, v) in obj {
                let id = k.trim_start_matches('v').to_string();
                let restricted = v["value"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|j| j["chansub"]["restricted_bitrates"].as_array().map(|a| !a.is_empty()))
                    .unwrap_or(false);
                out.insert(id, restricted);
            }
        }
        Ok(out)
    }

    /// OAuth Device Code flow (`twitch.tv/activate`) aligned with XtraPlus Android TV client_id & scopes.
    pub async fn request_device_code(&self) -> Result<DeviceCodeSession> {
        let resp = self
            .http
            .post("https://id.twitch.tv/oauth2/device")
            .form(&[
                ("client_id", DEVICE_AUTH_CLIENT_ID),
                (
                    "scopes",
                    "channel_read chat:read user_blocks_edit user_blocks_read user_follows_edit user_read",
                ),
            ])
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!("Device code request failed: HTTP {} ({})", status, text));
        }
        Ok(serde_json::from_str::<DeviceCodeSession>(&text)?)
    }

    pub async fn poll_device_token(&self, device_code: &str) -> Result<Option<String>> {
        let resp = self
            .http
            .post("https://id.twitch.tv/oauth2/token")
            .form(&[
                ("client_id", DEVICE_AUTH_CLIENT_ID),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let val: Value = resp.json().await?;
        Ok(val["access_token"].as_str().map(String::from))
    }

    pub async fn validate_token(&self, token: &str) -> Result<TokenValidation> {
        let resp = self
            .http
            .get("https://id.twitch.tv/oauth2/validate")
            .header(header::AUTHORIZATION, format!("OAuth {token}"))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Token validation failed: HTTP {}", resp.status()));
        }
        Ok(resp.json::<TokenValidation>().await?)
    }

    pub async fn fetch_user_profile(&self, login: &str) -> Result<(String, String, String)> {
        let query = r#"
            query UserProfile($login: String!) {
                user(login: $login) {
                    id
                    displayName
                    profileImageURL(width: 150)
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "login": login.to_lowercase() } });
        let data = self.gql_post(&body, false, None).await?;
        let u = &data["data"]["user"];
        Ok((
            u["id"].as_str().unwrap_or("").to_string(),
            u["displayName"].as_str().unwrap_or(login).to_string(),
            u["profileImageURL"].as_str().unwrap_or("").to_string(),
        ))
    }

    pub async fn fetch_video_seek_preview(&self, video_id: &str) -> Result<Option<String>> {
        let body = json!({
            "query": "query($id:ID!){video(id:$id){seekPreviewsURL animatedPreviewURL}}",
            "variables": { "id": video_id }
        });
        let data = self.gql_post(&body, false, None).await?;
        let v = &data["data"]["video"];
        Ok(v["seekPreviewsURL"]
            .as_str()
            .or_else(|| v["animatedPreviewURL"].as_str())
            .map(String::from))
    }

    /// Fetches a page of synchronized VOD / Live DVR replay chat comments via Twitch's
    /// official `VideoCommentsByOffsetOrCursor` persisted query (matching XtraPlus Android 1.4.19).
    pub async fn fetch_vod_comments(
        &self,
        video_id: &str,
        offset_secs: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<VodCommentsPage> {
        let clean_id = video_id.trim().trim_start_matches(['v', 'V']);
        if clean_id.is_empty() {
            return Err(anyhow!("Empty video_id"));
        }
        let mut vars = serde_json::Map::new();
        vars.insert("videoID".to_string(), json!(clean_id));
        if let Some(cur) = cursor.map(str::trim).filter(|s| !s.is_empty()) {
            vars.insert("cursor".to_string(), json!(cur));
        } else {
            vars.insert("contentOffsetSeconds".to_string(), json!(offset_secs.unwrap_or(0)));
        }
        let body = json!({
            "operationName": "VideoCommentsByOffsetOrCursor",
            "variables": Value::Object(vars),
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "b70a3591ff0f4e0313d126c6a1502d79a1c02baebb288227c582044aa76adf6a"
                }
            }
        });
        // Use OkHttp-style `stream_http` (exact XtraPlus Android UA + Client-ID): Twitch's WAF enforces
        // browser `Client-Integrity` whenever a desktop Chrome User-Agent calls `VideoCommentsByOffsetOrCursor`,
        // whereas Android OkHttp UA succeeds directly without integrity challenges.
        let resp = self
            .stream_http
            .post(GQL_URL)
            .header("Client-ID", &self.android_client_id)
            .json(&body)
            .send()
            .await
            .context("Twitch GQL VOD comments request failed")?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            return Err(anyhow!(
                "Twitch GQL VOD comments HTTP {}: {}",
                status,
                &text[..text.len().min(200)]
            ));
        }
        let data: Value = serde_json::from_str(&text).context("Invalid Twitch VOD comments JSON")?;
        if let Some(errs) = data["errors"].as_array() {
            if !errs.is_empty() && data["data"]["video"]["comments"].is_null() {
                let msg = errs[0]["message"].as_str().unwrap_or("Twitch GQL error");
                return Err(anyhow!("VideoCommentsByOffsetOrCursor: {msg}"));
            }
        }
        Ok(parse_vod_comments_page(&data))
    }

    pub async fn fetch_channel_about(&self, login: &str) -> Result<ChannelAboutInfo> {
        let query = r#"
            query ChannelAbout($login: String!) {
                user(login: $login) {
                    id
                    login
                    displayName
                    description
                    profileImageURL(width: 150)
                    followers { totalCount }
                    channel {
                        socialMedias {
                            name
                            title
                            url
                        }
                        goals {
                            edges {
                                node {
                                    id
                                    description
                                    currentContributions
                                    targetContributions
                                    contributionType
                                }
                            }
                        }
                    }
                    panels {
                        ... on DefaultPanel {
                            title
                            description
                            imageURL
                            linkURL
                        }
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "login": login.to_lowercase() } });
        let data = self.gql_post(&body, false, None).await?;
        let u = &data["data"]["user"];
        let mut panels = Vec::new();
        if let Some(arr) = u["panels"].as_array() {
            for p in arr {
                let title = p["title"].as_str().unwrap_or("").trim().to_string();
                let desc = p["description"].as_str().unwrap_or("").trim().to_string();
                let img = p["imageURL"].as_str().filter(|s| !s.is_empty()).map(String::from);
                let link = p["linkURL"].as_str().filter(|s| !s.is_empty()).map(String::from);
                if title.is_empty() && desc.is_empty() && img.is_none() {
                    continue;
                }
                panels.push(ChannelPanel {
                    title,
                    description: desc,
                    image_url: img,
                    link_url: link,
                });
            }
        }
        let mut social_medias = Vec::new();
        if let Some(arr) = u["channel"]["socialMedias"].as_array() {
            for sm in arr {
                let url = sm["url"].as_str().unwrap_or("").trim().to_string();
                let title = sm["title"].as_str().unwrap_or("").trim().to_string();
                let name = sm["name"].as_str().unwrap_or("").trim().to_string();
                if !url.is_empty() && (!title.is_empty() || !name.is_empty()) {
                    social_medias.push(SocialMediaLink {
                        name,
                        title: if title.is_empty() { url.clone() } else { title },
                        url,
                    });
                }
            }
        }
        let mut goals = Vec::new();
        if let Some(edges) = u["channel"]["goals"]["edges"].as_array() {
            for e in edges {
                let n = &e["node"];
                let target = n["targetContributions"].as_u64().unwrap_or(0);
                let current = n["currentContributions"].as_u64().unwrap_or(0);
                if target == 0 {
                    continue;
                }
                // Show active (in-progress) goals first, max 2 like Twitch!
                if current < target {
                    goals.push(ChannelGoalInfo {
                        id: n["id"].as_str().unwrap_or("").to_string(),
                        description: n["description"].as_str().unwrap_or("").trim().to_string(),
                        current,
                        target,
                        kind: n["contributionType"].as_str().unwrap_or("FOLLOWERS").to_string(),
                    });
                }
                if goals.len() >= 2 {
                    break;
                }
            }
        }
        Ok(ChannelAboutInfo {
            id: u["id"].as_str().unwrap_or("").to_string(),
            login: u["login"].as_str().unwrap_or(login).to_string(),
            display_name: u["displayName"].as_str().unwrap_or(login).to_string(),
            description: u["description"].as_str().unwrap_or("").to_string(),
            avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
            followers_count: u["followers"]["totalCount"].as_u64().unwrap_or(0),
            panels,
            social_medias,
            goals,
        })
    }

    /// Checks whether the logged-in user follows `channel_login` on Twitch.
    pub async fn check_is_following(&self, channel_login: &str) -> Result<bool> {
        Ok(self.check_follow_and_notifications(channel_login).await?.0)
    }

    /// Returns `(is_following, live_notifications_enabled)` directly from Twitch GQL (`self.follower.notificationSettings.isEnabled`).
    pub async fn check_follow_and_notifications(&self, channel_login: &str) -> Result<(bool, bool)> {
        let Some(tok) = self.web_token.as_deref().or(self.code_token.as_deref()) else {
            return Ok((false, false));
        };
        let query = r#"
            query CheckFollow($login: String!) {
                user(login: $login) {
                    self {
                        follower {
                            followedAt
                            notificationSettings {
                                isEnabled
                            }
                        }
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "login": channel_login.to_lowercase() } });
        let data = self.gql_post(&body, false, Some(tok)).await?;
        let follower = &data["data"]["user"]["self"]["follower"];
        let following = !follower.is_null();
        let notif_on = follower["notificationSettings"]["isEnabled"]
            .as_bool()
            .unwrap_or(false);
        Ok((following, notif_on))
    }

    /// Exact XtraPlus `LiveNotificationsToggle_ToggleNotifications` persisted mutation:
    /// toggles the live notification bell directly on the user's Twitch account!
    pub async fn toggle_channel_notifications(&self, target_user_id: &str, enable: bool) -> Result<bool> {
        let tok = self
            .web_token
            .as_deref()
            .or(self.code_token.as_deref())
            .ok_or_else(|| anyhow!("Not logged in"))?;
        let body = json!({
            "operationName": "LiveNotificationsToggle_ToggleNotifications",
            "variables": {
                "input": {
                    "disableNotifications": !enable,
                    "targetID": target_user_id
                }
            },
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "2319a2486246f63b13ffc0d1c317c89df177150185352791a81eb7bced0128a1"
                }
            }
        });
        let data = self.gql_post(&body, false, Some(tok)).await?;
        if let Some(errs) = data["errors"].as_array() {
            if let Some(first) = errs.first() {
                let msg = first["message"].as_str().unwrap_or("Twitch notification error");
                return Err(anyhow!("{msg}"));
            }
        }
        Ok(enable)
    }

    /// Resolves the ongoing live archive VOD + Twitch storyboard / low-res CloudFront preview URL
    /// for full Live DVR rewind & timeline hover thumbnails (ported from Twitch Guard's 30-dvr.js).
    pub async fn fetch_live_dvr_info(&self, channel_login: &str) -> Result<LiveDvrInfo> {
        let query = r#"
            query LiveDvr($login: String!) {
                user(login: $login) {
                    stream {
                        id
                        createdAt
                        archiveVideo {
                            id
                        }
                    }
                    videos(first: 2, type: ARCHIVE, sort: TIME) {
                        edges {
                            node {
                                id
                                createdAt
                                lengthSeconds
                                status
                                seekPreviewsURL
                                animatedPreviewURL
                            }
                        }
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "login": channel_login.to_lowercase() } });
        let data = self.gql_post(&body, false, None).await?;
        let user = &data["data"]["user"];
        let stream = &user["stream"];
        let stream_created = stream["createdAt"].as_str().map(String::from);
        let archive_id = stream["archiveVideo"]["id"].as_str().map(String::from);

        let stream_ts = stream_created
            .as_deref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp());
        let live_elapsed = stream_ts
            .map(|s| (chrono::Utc::now().timestamp() - s).max(0) as u64)
            .unwrap_or(0);

        let edges = user["videos"]["edges"].as_array();
        let mut matched_id = archive_id.clone();
        let mut matched_seek: Option<String> = None;
        let mut matched_anim: Option<String> = None;
        let mut matched_len: u64 = 0;

        if let Some(edges) = edges {
            for edge in edges {
                let n = &edge["node"];
                let node_id = n["id"].as_str().unwrap_or("");
                let status = n["status"].as_str().unwrap_or("");
                let vid_ts = n["createdAt"]
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|d| d.timestamp());
                let close_to_stream = match (stream_ts, vid_ts) {
                    (Some(s), Some(v)) => (s - v).abs() <= 1200,
                    _ => false,
                };
                let same_archive = archive_id.as_deref().map(|a| a == node_id).unwrap_or(false);
                if same_archive || status.eq_ignore_ascii_case("RECORDING") || close_to_stream {
                    if matched_id.is_none() && !node_id.is_empty() {
                        matched_id = Some(node_id.to_string());
                    }
                    matched_seek = n["seekPreviewsURL"].as_str().map(String::from);
                    matched_anim = n["animatedPreviewURL"].as_str().map(String::from);
                    matched_len = n["lengthSeconds"].as_u64().unwrap_or(0);
                    break;
                }
            }
        }

        // If archiveVideo existed but wasn't listed in videos(), query video(id) directly for seekPreviewsURL
        if let Some(ref vid) = matched_id {
            if matched_seek.is_none() && matched_anim.is_none() {
                let vq = json!({
                    "query": "query($id:ID!){video(id:$id){lengthSeconds seekPreviewsURL animatedPreviewURL}}",
                    "variables": { "id": vid }
                });
                if let Ok(vd) = self.gql_post(&vq, false, None).await {
                    let vn = &vd["data"]["video"];
                    matched_seek = vn["seekPreviewsURL"].as_str().map(String::from);
                    matched_anim = vn["animatedPreviewURL"].as_str().map(String::from);
                    matched_len = matched_len.max(vn["lengthSeconds"].as_u64().unwrap_or(0));
                }
            }
        }

        let Some(video_id) = matched_id.filter(|v| !v.is_empty()) else {
            return Ok(LiveDvrInfo {
                available: false,
                video_id: String::new(),
                duration_secs: live_elapsed,
                started_at: stream_created,
                seek_previews_url: None,
                storyboard: None,
                low_res_preview_url: None,
                direct_dvr_url: None,
            });
        };

        let info_url = matched_seek.clone().or_else(|| {
            matched_anim.as_deref().and_then(|anim| {
                anim.rsplit_once('/')
                    .map(|(base, _)| format!("{base}/{video_id}-info.json"))
            })
        });

        let storyboard = match info_url.as_deref() {
            Some(u) => self.fetch_storyboard(u).await.ok().flatten(),
            None => None,
        };

        // Fallback to direct low-res CloudFront DVR playlist (160p30/360p30/480p30, or chunked for non-transcoded channels)
        // for live hover video preview when Twitch hasn't published the storyboard sprite sheet yet.
        let mut low_res_preview_url = None;
        if storyboard.is_none() {
            let preview_src = info_url.as_deref().or(matched_anim.as_deref());
            if let Some(src) = preview_src {
                if let Some((folder, _)) = src.split_once("/storyboards/") {
                    for rend in ["160p30", "360p30", "480p30", "chunked"] {
                        let cand = format!("{folder}/{rend}/index-dvr.m3u8");
                        if let Ok(resp) = self
                            .http
                            .get(&cand)
                            .timeout(Duration::from_secs(3))
                            .send()
                            .await
                        {
                            if resp.status().is_success() {
                                low_res_preview_url = Some(cand);
                                break;
                            }
                        }
                    }
                }
            }
        }

        let duration_secs = matched_len.max(live_elapsed);
        Ok(LiveDvrInfo {
            available: true,
            video_id,
            duration_secs,
            started_at: stream_created,
            seek_previews_url: info_url.or(matched_anim),
            storyboard,
            low_res_preview_url,
            direct_dvr_url: None,
        })
    }

    /// Parses Twitch's `storyboards/...-info.json` for timeline hover thumbnail previews.
    pub async fn fetch_storyboard(&self, seek_previews_url: &str) -> Result<Option<StoryboardSpec>> {
        if !seek_previews_url.contains(".json") {
            return Ok(None);
        }
        let resp = self
            .http
            .get(seek_previews_url)
            .timeout(Duration::from_secs(4))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let arr: Value = resp.json().await?;
        let Some(list) = arr.as_array() else {
            return Ok(None);
        };
        // Pick medium/high quality storyboard (highest width <= 320)
        let best = list
            .iter()
            .max_by_key(|item| item["width"].as_u64().unwrap_or(0))
            .or_else(|| list.first());
        let Some(spec) = best else {
            return Ok(None);
        };
        let base_url = seek_previews_url
            .rsplit_once('/')
            .map(|(b, _)| format!("{b}/"))
            .unwrap_or_default();
        let images: Vec<String> = spec["images"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if images.is_empty() {
            return Ok(None);
        }
        Ok(Some(StoryboardSpec {
            base_url,
            images,
            width: spec["width"].as_u64().unwrap_or(220) as u32,
            height: spec["height"].as_u64().unwrap_or(124) as u32,
            cols: spec["cols"].as_u64().unwrap_or(5) as u32,
            rows: spec["rows"].as_u64().unwrap_or(10) as u32,
            count: spec["count"].as_u64().unwrap_or(0) as u32,
            interval_secs: spec["interval"].as_f64().unwrap_or(10.0).max(1.0),
        }))
    }

    /// Loads Channel Points balance, custom icon/name, bonus claim ID, watch streak, Bits balance,
    /// AND BOTH automatic & custom rewards (ported from XtraPlus `GraphQLRepository.loadChannelPointsStore`).
    pub async fn fetch_channel_points_store(&self, login: &str) -> Result<ChannelPointsStore> {
        let tok = self.web_token.as_deref().or(self.code_token.as_deref());
        let clean = login.trim().to_lowercase();

        // 1. Primary call: exact Twitch persisted query `ChannelPointsContext` (returns customRewards + automaticRewards + watchStreak!)
        let persisted_body = json!({
            "operationName": "ChannelPointsContext",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "33884dcfeab64eb44c2d61255145643cf69ea993e0c6c2ecb0fa46238586a111"
                }
            },
            "variables": {
                "channelLogin": clean.clone(),
                "includeGoalTypes": ["CREATOR", "BOOST"]
            }
        });
        // 2. Parallel light query for Bits balance, unlockable emote variants + fallback raw user/channel points if persisted fails
        let raw_query = json!({
            "query": "query($login: String!) { currentUser { id bitsBalance } user(login: $login, lookupType: ALL) { id channel { id self { communityPoints { balance availableClaim { id } } } communityPointsSettings { name isEnabled image { url url2x url4x } automaticRewards { id type cost defaultCost isEnabled isHiddenForSubs backgroundColor defaultBackgroundColor image { url url2x url4x } defaultImage { url url2x url4x } } customRewards { id title prompt cost isEnabled isPaused isInStock isUserInputRequired isSubOnly backgroundColor cooldownExpiresAt image { url url2x url4x } defaultImage { url url2x url4x } } emoteVariants { id isUnlockable emote { id token } modifications { id emote { id token } modifier { id } } } } } } }",
            "variables": { "login": clean.clone() }
        });

        let (pers_res, raw_res) = tokio::join!(
            self.gql_post(&persisted_body, false, tok),
            self.gql_post(&raw_query, false, tok),
        );

        let pers_ch = pers_res
            .as_ref()
            .ok()
            .and_then(|d| {
                let c = &d["data"]["community"]["channel"];
                if c.is_object() { Some(c) } else { None }
            });
        let raw_data = raw_res.as_ref().ok();
        let raw_user = raw_data.map(|d| &d["data"]["user"]);
        let raw_ch = raw_user.and_then(|u| if u["channel"].is_object() { Some(&u["channel"]) } else { None });
        let ch = pers_ch.or(raw_ch).ok_or_else(|| anyhow!("ChannelPoints indisponible"))?;

        let channel_id = ch["id"]
            .as_str()
            .or_else(|| raw_user.and_then(|u| u["id"].as_str()))
            .unwrap_or("")
            .to_string();
        let bits_balance = raw_data
            .and_then(|d| d["data"]["currentUser"]["bitsBalance"].as_i64())
            .unwrap_or(0);

        let self_pts = &ch["self"]["communityPoints"];
        let balance = self_pts["balance"]
            .as_i64()
            .or_else(|| raw_ch.and_then(|c| c["self"]["communityPoints"]["balance"].as_i64()));
        let available_claim_id = self_pts["availableClaim"]["id"]
            .as_str()
            .or_else(|| raw_ch.and_then(|c| c["self"]["communityPoints"]["availableClaim"]["id"].as_str()))
            .filter(|s| !s.is_empty())
            .map(String::from);
        let watch_streak_count = self_pts["watchStreak"]["streakCount"]
            .as_u64()
            .or_else(|| {
                ch["self"]["communityPoints"]["activeMultipliers"]
                    .as_array()
                    .and_then(|_| None)
            })
            .unwrap_or(0) as u32;

        let settings = &ch["communityPointsSettings"];
        let raw_settings = raw_ch.map(|c| &c["communityPointsSettings"]);
        let points_name = settings["name"]
            .as_str()
            .or_else(|| raw_settings.and_then(|s| s["name"].as_str()))
            .filter(|s| !s.is_empty())
            .unwrap_or("Channel Points")
            .to_string();
        let points_icon_url = settings["image"]["url2x"]
            .as_str()
            .or_else(|| settings["image"]["url"].as_str())
            .or_else(|| raw_settings.and_then(|s| s["image"]["url2x"].as_str().or(s["image"]["url"].as_str())))
            .map(String::from);

        let mut rewards = Vec::new();
        let mut auto_count = 0usize;
        let mut custom_count = 0usize;

        // Parse automaticRewards (Highlight My Message, Unlock Random Emote, etc.)
        let auto_arr = settings["automaticRewards"]
            .as_array()
            .or_else(|| raw_settings.and_then(|s| s["automaticRewards"].as_array()));
        if let Some(arr) = auto_arr {
            for r in arr {
                if !r["isEnabled"].as_bool().unwrap_or(true) {
                    continue;
                }
                let rtype = r["type"].as_str().unwrap_or("");
                let (title, prompt, needs_input) = match rtype {
                    "SINGLE_MESSAGE_BYPASS_SUB_MODE" => (
                        "Send a Message in Sub-Only Mode",
                        "Send a message even while Subscriber-Only mode is enabled.",
                        true,
                    ),
                    "SEND_HIGHLIGHTED_MESSAGE" => (
                        "Highlight My Message",
                        "Highlight your next message in chat.",
                        true,
                    ),
                    "RANDOM_SUB_EMOTE_UNLOCK" => (
                        "Unlock a Random Sub Emote",
                        "Unlock a random subscriber emote for 24 hours.",
                        false,
                    ),
                    "CHOSEN_SUB_EMOTE_UNLOCK" => (
                        "Choose an Emote to Unlock",
                        "Unlock the subscriber emote of your choice for 24 hours.",
                        false,
                    ),
                    "CHOSEN_MODIFIED_SUB_EMOTE_UNLOCK" => (
                        "Modify a Single Emote",
                        "Add a visual effect to an emote for 24 hours.",
                        false,
                    ),
                    _ => continue,
                };
                let cost = r["cost"]
                    .as_i64()
                    .or_else(|| r["defaultCost"].as_i64())
                    .unwrap_or(0);
                if cost <= 0 {
                    continue;
                }
                let img = r["image"]["url2x"]
                    .as_str()
                    .or_else(|| r["image"]["url"].as_str())
                    .or_else(|| r["defaultImage"]["url2x"].as_str())
                    .or_else(|| r["defaultImage"]["url"].as_str())
                    .map(String::from);
                let bg = r["backgroundColor"]
                    .as_str()
                    .or_else(|| r["defaultBackgroundColor"].as_str())
                    .unwrap_or("#00c7ac")
                    .to_string();
                auto_count += 1;
                rewards.push(ChannelPointReward {
                    id: r["id"].as_str().unwrap_or(rtype).to_string(),
                    reward_type: Some(rtype.to_string()),
                    title: title.to_string(),
                    prompt: prompt.to_string(),
                    cost,
                    is_paused: false,
                    is_in_stock: true,
                    is_user_input_required: needs_input,
                    is_sub_only: false,
                    is_automatic: true,
                    background_color: bg,
                    cooldown_expires_at: None,
                    image_url: img,
                });
            }
        }

        // Parse streamer customRewards
        let custom_arr = settings["customRewards"]
            .as_array()
            .filter(|a| !a.is_empty())
            .or_else(|| raw_settings.and_then(|s| s["customRewards"].as_array()));
        if let Some(arr) = custom_arr {
            for r in arr {
                let (Some(id), Some(title), Some(cost)) = (
                    r["id"].as_str().filter(|s| !s.is_empty()),
                    r["title"].as_str().filter(|s| !s.is_empty()),
                    r["cost"].as_i64(),
                ) else {
                    continue;
                };
                if !r["isEnabled"].as_bool().unwrap_or(true) {
                    continue;
                }
                let img = r["image"]["url2x"]
                    .as_str()
                    .or_else(|| r["image"]["url"].as_str())
                    .or_else(|| r["defaultImage"]["url2x"].as_str())
                    .or_else(|| r["defaultImage"]["url"].as_str())
                    .map(String::from);
                custom_count += 1;
                rewards.push(ChannelPointReward {
                    id: id.to_string(),
                    reward_type: None,
                    title: title.to_string(),
                    prompt: r["prompt"].as_str().unwrap_or("").to_string(),
                    cost,
                    is_paused: r["isPaused"].as_bool().unwrap_or(false),
                    is_in_stock: r["isInStock"].as_bool().unwrap_or(true),
                    is_user_input_required: r["isUserInputRequired"].as_bool().unwrap_or(false),
                    is_sub_only: r["isSubOnly"].as_bool().unwrap_or(false),
                    is_automatic: false,
                    background_color: r["backgroundColor"]
                        .as_str()
                        .unwrap_or("#9146ff")
                        .to_string(),
                    cooldown_expires_at: r["cooldownExpiresAt"].as_str().map(String::from),
                    image_url: img,
                });
            }
        }
        // Sort strictly by ascending cost like official Twitch web UI (automatic + custom mixed by price)
        rewards.sort_by(|a, b| {
            a.cost
                .cmp(&b.cost)
                .then_with(|| b.is_automatic.cmp(&a.is_automatic))
                .then_with(|| a.title.cmp(&b.title))
        });

        // Parse channel emoteVariants (unlockable sub emotes + Twitch emote modifiers for automatic rewards)
        let mut emote_variants = Vec::new();
        let variant_arr = raw_settings
            .and_then(|s| s["emoteVariants"].as_array())
            .filter(|a| !a.is_empty())
            .or_else(|| settings["emoteVariants"].as_array());
        if let Some(arr) = variant_arr {
            for v in arr {
                let id = v["emote"]["id"]
                    .as_str()
                    .or_else(|| v["id"].as_str())
                    .unwrap_or("")
                    .trim();
                let token = v["emote"]["token"].as_str().unwrap_or("").trim();
                if id.is_empty() || token.is_empty() {
                    continue;
                }
                let is_unlockable = v["isUnlockable"].as_bool().unwrap_or(false);
                let mut modifications = Vec::new();
                if let Some(mods) = v["modifications"].as_array() {
                    for m in mods {
                        let mid = m["emote"]["id"]
                            .as_str()
                            .or_else(|| m["id"].as_str())
                            .unwrap_or("")
                            .trim();
                        let mtok = m["emote"]["token"].as_str().unwrap_or("").trim();
                        let mod_code = m["modifier"]["id"].as_str().unwrap_or("").trim();
                        if mid.is_empty() || mod_code.is_empty() {
                            continue;
                        }
                        modifications.push(ChannelPointEmoteMod {
                            id: mid.to_string(),
                            token: if mtok.is_empty() {
                                format!("{token}_{}", mod_code.trim_start_matches("MOD_"))
                            } else {
                                mtok.to_string()
                            },
                            modifier_id: mod_code.to_string(),
                            url: format!(
                                "https://static-cdn.jtvnw.net/emoticons/v2/{mid}/default/dark/2.0"
                            ),
                        });
                    }
                }
                emote_variants.push(ChannelPointEmoteVariant {
                    id: id.to_string(),
                    token: token.to_string(),
                    url: format!(
                        "https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"
                    ),
                    is_unlockable,
                    modifications,
                });
            }
            emote_variants.sort_by(|a, b| a.token.to_lowercase().cmp(&b.token.to_lowercase()));
        }

        xtra_core::diag::info(
            "POINTS",
            format!(
                "[{clean}] Points « {points_name} » · solde={} · custom={custom_count} · auto={auto_count} · emotes_unlock={} · coffre={} · has_code={}",
                balance.map(|b| b.to_string()).unwrap_or_else(|| "invité".into()),
                emote_variants.iter().filter(|e| e.is_unlockable).count(),
                if available_claim_id.is_some() { "DISPO(+50)" } else { "non" },
                self.code_token.is_some()
            ),
        );

        Ok(ChannelPointsStore {
            channel_id,
            points_name,
            points_icon_url,
            balance,
            available_claim_id,
            bits_balance,
            watch_streak_count,
            rewards,
            emote_variants,
        })
    }

    /// Sends Twitch's official `minute-watched` Spade telemetry beacon (exact port of XtraPlus `PlayerRepository.kt:797`)
    /// so Twitch credits passive Channel Points (+10 / 5 min), Watch Streaks, and Drops watch minutes!
    pub async fn send_minute_watched_beacon(
        &self,
        channel_login: &str,
        channel_id: &str,
        stream_id: &str,
        user_id: Option<&str>,
        game_name: Option<&str>,
        game_id: Option<&str>,
    ) -> Result<bool> {
        if channel_id.is_empty() || stream_id.is_empty() {
            return Ok(false);
        }
        let mut props = json!({
            "broadcast_id": stream_id,
            "channel_id": channel_id,
            "channel": channel_login.to_lowercase(),
            "hidden": false,
            "live": true,
            "location": "channel",
            "logged_in": user_id.map(|u| !u.is_empty()).unwrap_or(false),
            "muted": false,
            "player": "site",
        });
        if let Some(g) = game_name.filter(|s| !s.is_empty()) {
            props["game"] = json!(g);
        }
        if let Some(gid) = game_id.filter(|s| !s.is_empty()) {
            props["game_id"] = json!(gid);
        }
        if let Some(uid) = user_id.filter(|s| !s.is_empty()) {
            if let Ok(num) = uid.parse::<u64>() {
                props["user_id"] = json!(num);
            } else {
                props["user_id"] = json!(uid);
            }
        }
        let payload = json!([{
            "event": "minute-watched",
            "properties": props,
        }])
        .to_string();
        let encoded = format!("data={}", base64_encode_std(payload.as_bytes()));
        let resp = self
            .http
            .post("https://spade.twitch.tv/track")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .timeout(Duration::from_secs(6))
            .body(encoded)
            .send()
            .await?;
        let ok = resp.status().is_success() || resp.status().as_u16() == 204;
        xtra_core::diag::info(
            "POINTS",
            format!(
                "[{channel_login}] Beacon minute-watched -> HTTP {} (logged_in={} · code_tv={})",
                resp.status().as_u16(),
                user_id.is_some(),
                self.code_token.is_some()
            ),
        );
        Ok(ok)
    }

    fn mutation_auth(&self) -> Option<(&str, bool)> {
        if let Some(tok) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            Some((tok, true))
        } else if let Some(tok) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            Some((tok, false))
        } else {
            None
        }
    }

    pub async fn claim_channel_points_bonus(&self, channel_id: &str, claim_id: &str) -> Result<bool> {
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required"))?;
        let body = json!({
            "operationName": "ClaimCommunityPoints",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "46aaeebe02c99afdf4fc97c7c0cba964124bf6b0af229395f1f6d1feed05b3d0"
                }
            },
            "variables": {
                "input": { "channelID": channel_id, "claimID": claim_id }
            }
        });
        let data = self.gql_post(&body, use_android, Some(tok)).await?;
        if let Some(err) = data["errors"][0]["message"].as_str() {
            xtra_core::diag::warn("POINTS", format!("Claim bonus échoué (android={use_android}): {err}"));
            return Ok(false);
        }
        let claim_obj = &data["data"]["claimCommunityPoints"];
        if claim_obj.is_null() || !claim_obj.is_object() {
            xtra_core::diag::warn("POINTS", format!("Claim bonus réponse vide (android={use_android})"));
            return Ok(false);
        }
        let has_err = claim_obj["error"].is_object() && !claim_obj["error"].is_null();
        if has_err {
            let code = claim_obj["error"]["code"].as_str().unwrap_or("UNKNOWN");
            xtra_core::diag::warn("POINTS", format!("Claim bonus refusé ({code}, android={use_android})"));
            return Ok(false);
        }
        let new_bal = claim_obj["currentPoints"].as_i64();
        xtra_core::diag::info(
            "POINTS",
            format!("Claim bonus OK (android={use_android} · nouveau_solde={new_bal:?})"),
        );
        Ok(true)
    }

    pub async fn redeem_custom_reward(
        &self,
        channel_id: &str,
        reward_id: &str,
        title: &str,
        cost: i64,
        prompt: &str,
        text_input: Option<String>,
    ) -> Result<()> {
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required to spend Channel Points"))?;
        let tx_id = new_twitch_tx_id();
        let mut input = json!({
            "channelID": channel_id,
            "cost": cost,
            "prompt": prompt,
            "rewardID": reward_id,
            "title": title,
            "transactionID": tx_id,
        });
        if let Some(txt) = text_input.filter(|s| !s.trim().is_empty()) {
            input["textInput"] = json!(txt);
        }
        let persisted = json!({
            "operationName": "RedeemCustomReward",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "d56249a7adb4978898ea3412e196688d4ac3cea1c0c2dfd65561d229ea5dcc42"
                }
            },
            "variables": { "input": input.clone() }
        });
        let mut data = self.gql_post(&persisted, use_android, Some(tok)).await?;
        if data.to_string().contains("PersistedQueryNotFound") {
            let raw = json!({
                "query": "mutation($input: RedeemCommunityPointsCustomRewardInput!) { redeemCommunityPointsCustomReward(input: $input) { redemption { id } error { code } } }",
                "variables": { "input": input }
            });
            data = self.gql_post(&raw, use_android, Some(tok)).await?;
        }
        let err_code = data["data"]["redeemCommunityPointsCustomReward"]["error"]["code"]
            .as_str()
            .or_else(|| data["data"]["redeemCustomReward"]["error"]["code"].as_str());
        if let Some(code) = err_code {
            xtra_core::diag::warn(
                "POINTS",
                format!("Échange custom « {title} » refusé (android={use_android}): {code}"),
            );
            return Err(anyhow!("{}", format_points_error_code(code)));
        }
        if let Some(err) = data["errors"][0]["message"].as_str() {
            xtra_core::diag::warn(
                "POINTS",
                format!("Échange custom « {title} » erreur GQL (android={use_android}): {err}"),
            );
            return Err(anyhow!("{}", format_points_error_code(err)));
        }
        xtra_core::diag::info(
            "POINTS",
            format!("Échange custom « {title} » ({cost} pts) OK (android={use_android})"),
        );
        Ok(())
    }

    /// Redeems any of the 5 official Twitch automatic Channel Points rewards using
    /// Twitch's real GraphQL mutations via Android TV `mutation_auth()` (bypasses web integrity checks).
    pub async fn redeem_automatic_reward(
        &self,
        channel_id: &str,
        reward_type: &str,
        cost: i64,
        message: Option<String>,
        emote_id: Option<String>,
    ) -> Result<AutomaticRewardRedeemResult> {
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required to spend Channel Points"))?;
        let tx_id = new_twitch_tx_id();
        let (field_name, query, input) = match reward_type {
            "SEND_HIGHLIGHTED_MESSAGE" => {
                let msg = message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("Enter a message to highlight"))?;
                (
                    "sendHighlightedChatMessage",
                    "mutation($input: SendHighlightedChatMessageInput!) { sendHighlightedChatMessage(input: $input) { error { code } } }",
                    json!({
                        "channelID": channel_id,
                        "cost": cost,
                        "message": msg,
                        "transactionID": tx_id,
                    }),
                )
            }
            "SINGLE_MESSAGE_BYPASS_SUB_MODE" => {
                let msg = message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("Enter a message to send"))?;
                (
                    "sendChatMessageThroughSubscriberMode",
                    "mutation($input: SendChatMessageThroughSubscriberModeInput!) { sendChatMessageThroughSubscriberMode(input: $input) { error { code } } }",
                    json!({
                        "channelID": channel_id,
                        "cost": cost,
                        "message": msg,
                        "transactionID": tx_id,
                    }),
                )
            }
            "RANDOM_SUB_EMOTE_UNLOCK" => (
                "unlockRandomSubscriberEmote",
                "mutation($input: UnlockRandomSubscriberEmoteInput!) { unlockRandomSubscriberEmote(input: $input) { error { code } emote { id token } } }",
                json!({
                    "channelID": channel_id,
                    "cost": cost,
                    "transactionID": tx_id,
                }),
            ),
            "CHOSEN_SUB_EMOTE_UNLOCK" => {
                let eid = emote_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("Choose an emote to unlock"))?;
                (
                    "unlockChosenSubscriberEmote",
                    "mutation($input: UnlockChosenSubscriberEmoteInput!) { unlockChosenSubscriberEmote(input: $input) { error { code } } }",
                    json!({
                        "channelID": channel_id,
                        "cost": cost,
                        "emoteID": eid,
                        "transactionID": tx_id,
                    }),
                )
            }
            "CHOSEN_MODIFIED_SUB_EMOTE_UNLOCK" => {
                let eid = emote_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow!("Choose an emote and effect"))?;
                (
                    "unlockChosenModifiedSubscriberEmote",
                    "mutation($input: UnlockChosenModifiedSubscriberEmoteInput!) { unlockChosenModifiedSubscriberEmote(input: $input) { error { code } } }",
                    json!({
                        "channelID": channel_id,
                        "cost": cost,
                        "emoteID": eid,
                        "transactionID": tx_id,
                    }),
                )
            }
            other => return Err(anyhow!("Unsupported automatic reward: {other}")),
        };

        let body = json!({
            "query": query,
            "variables": { "input": input }
        });
        let data = self.gql_post(&body, use_android, Some(tok)).await?;

        if let Some(code) = data["data"][field_name]["error"]["code"].as_str() {
            xtra_core::diag::warn(
                "POINTS",
                format!("Récompense auto {reward_type} refusée (android={use_android}): {code}"),
            );
            return Err(anyhow!("{}", format_points_error_code(code)));
        }
        if let Some(err) = data["errors"][0]["message"].as_str() {
            xtra_core::diag::warn(
                "POINTS",
                format!("Récompense auto {reward_type} erreur GQL (android={use_android}): {err}"),
            );
            return Err(anyhow!("{}", format_points_error_code(err)));
        }

        let payload = &data["data"][field_name];
        if payload.is_null() {
            xtra_core::diag::warn(
                "POINTS",
                format!("Récompense auto {reward_type} réponse vide (android={use_android})"),
            );
            return Err(anyhow!("Empty response from Twitch for this reward"));
        }

        let (unlocked_id, unlocked_token) = if reward_type == "RANDOM_SUB_EMOTE_UNLOCK" {
            (
                payload["emote"]["id"].as_str().map(String::from),
                payload["emote"]["token"].as_str().map(String::from),
            )
        } else if reward_type == "CHOSEN_SUB_EMOTE_UNLOCK"
            || reward_type == "CHOSEN_MODIFIED_SUB_EMOTE_UNLOCK"
        {
            (emote_id.clone(), None)
        } else {
            (None, None)
        };
        let unlocked_url = unlocked_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|id| format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"));

        xtra_core::diag::info(
            "POINTS",
            format!(
                "Récompense auto {reward_type} ({cost} pts) OK (android={use_android} · emote={:?})",
                unlocked_token.as_deref().or(unlocked_id.as_deref())
            ),
        );

        Ok(AutomaticRewardRedeemResult {
            reward_type: reward_type.to_string(),
            unlocked_emote_id: unlocked_id,
            unlocked_emote_token: unlocked_token,
            unlocked_emote_url: unlocked_url,
        })
    }

    /// Loads current pinned chat message on a channel (ported from XtraPlus `loadPinnedChatMessage`),
    /// including native Twitch emote fragment positions so emotes render cleanly instead of raw text.
    pub async fn fetch_pinned_chat_message(&self, channel_id: &str) -> Result<Option<PinnedChatItem>> {
        if channel_id.is_empty() {
            return Ok(None);
        }
        let tok = self.web_token.as_deref().or(self.code_token.as_deref());
        let body = json!({
            "query": "query($id: ID!) { channel(id: $id) { pinnedChatMessages(first: 1) { edges { node { id startsAt endsAt pinnedBy { login displayName } pinnedMessage { id content { text fragments { text content { __typename ... on Emote { id token } } } } sender { login displayName chatColor } } } } } } }",
            "variables": { "id": channel_id }
        });
        let data = self.gql_post(&body, false, tok).await?;
        let Some(node) = data["data"]["channel"]["pinnedChatMessages"]["edges"][0]["node"].as_object() else {
            return Ok(None);
        };
        let id = node.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let content_obj = node.get("pinnedMessage").and_then(|m| m.get("content"));
        let mut raw_text = String::new();
        let mut twitch_emotes: Vec<PinnedChatEmote> = Vec::new();
        if let Some(frags) = content_obj.and_then(|c| c.get("fragments")).and_then(|v| v.as_array()) {
            let mut char_pos = 0usize;
            for f in frags {
                let ft = f["text"].as_str().unwrap_or("");
                if ft.is_empty() {
                    continue;
                }
                let len = ft.chars().count();
                if let Some(eid) = f["content"]["id"].as_str().filter(|s| !s.is_empty()) {
                    twitch_emotes.push(PinnedChatEmote {
                        id: eid.to_string(),
                        start: char_pos,
                        end: char_pos + len.saturating_sub(1),
                    });
                }
                raw_text.push_str(ft);
                char_pos += len;
            }
        }
        if raw_text.trim().is_empty() {
            raw_text = content_obj
                .and_then(|c| c.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            twitch_emotes.clear();
        }
        let lead_trim_chars = raw_text.chars().take_while(|c| c.is_whitespace()).count();
        let text = raw_text.trim().to_string();
        if id.is_empty() || text.is_empty() {
            return Ok(None);
        }
        let text_char_len = text.chars().count();
        if lead_trim_chars > 0 {
            twitch_emotes.retain_mut(|e| {
                if e.end < lead_trim_chars {
                    return false;
                }
                e.start = e.start.saturating_sub(lead_trim_chars);
                e.end = e.end.saturating_sub(lead_trim_chars);
                e.start < text_char_len && e.end < text_char_len
            });
        } else {
            twitch_emotes.retain(|e| e.start < text_char_len && e.end < text_char_len);
        }
        let sender = node
            .get("pinnedMessage")
            .and_then(|m| m["sender"]["displayName"].as_str().or(m["sender"]["login"].as_str()))
            .unwrap_or("Chat")
            .to_string();
        let sender_color = node
            .get("pinnedMessage")
            .and_then(|m| m["sender"]["chatColor"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let pinned_by = node
            .get("pinnedBy")
            .and_then(|p| p["displayName"].as_str().or(p["login"].as_str()))
            .unwrap_or("")
            .to_string();
        Ok(Some(PinnedChatItem {
            id,
            sender,
            sender_color,
            pinned_by,
            text,
            twitch_emotes,
        }))
    }

    /// Loads active Twitch Poll & Prediction on a channel (ported from XtraPlus `loadActivePollAndPrediction`).
    pub async fn fetch_active_live_events(&self, login: &str) -> Result<ActiveLiveEvents> {
        let tok = self.web_token.as_deref().or(self.code_token.as_deref());
        let clean = login.trim().to_lowercase();
        let poll_body = json!({
            "query": "query($login: String!) { user(login: $login) { viewablePoll { id title status startedAt durationSeconds votes { total } choices { id title votes { total } totalVoters } settings { communityPointsVotes { isEnabled cost } } } } }",
            "variables": { "login": clean.clone() }
        });
        let pred_body = json!({
            "query": "query($login: String!) { channel(name: $login) { activePredictionEvents { id title status createdAt predictionWindowSeconds winningOutcome { id } outcomes { id title color totalPoints totalUsers } self { prediction { points outcome { id } } } } lockedPredictionEvents { id title status createdAt predictionWindowSeconds winningOutcome { id } outcomes { id title color totalPoints totalUsers } self { prediction { points outcome { id } } } } } }",
            "variables": { "login": clean.clone() }
        });
        let hype_body = json!({
            "query": "query($login: String!) { channel(name: $login) { hypeTrain { execution { id expiresAt progress { level { value goal } total progression goal } isGoldenKappaTrain isTreasureTrain } } } }",
            "variables": { "login": clean }
        });
        let (poll_res, pred_res, hype_res) = tokio::join!(
            self.gql_post(&poll_body, false, tok),
            self.gql_post(&pred_body, false, tok),
            self.gql_post(&hype_body, false, tok),
        );

        let poll = poll_res.ok().and_then(|d| {
            let p = &d["data"]["user"]["viewablePoll"];
            let id = p["id"].as_str()?.to_string();
            let status = p["status"].as_str().unwrap_or("ACTIVE").to_uppercase();
            if status != "ACTIVE" {
                return None;
            }
            let choices: Vec<PollChoiceInfo> = p["choices"]
                .as_array()?
                .iter()
                .filter_map(|c| {
                    Some(PollChoiceInfo {
                        id: c["id"].as_str()?.to_string(),
                        title: c["title"].as_str()?.to_string(),
                        votes: c["votes"]["total"]
                            .as_u64()
                            .or_else(|| c["totalVoters"].as_u64())
                            .unwrap_or(0),
                    })
                })
                .collect();
            if choices.is_empty() {
                return None;
            }
            let total_votes = p["votes"]["total"]
                .as_u64()
                .unwrap_or_else(|| choices.iter().map(|c| c.votes).sum());
            let (remaining_secs, ends_at_ms) = p["startedAt"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .and_then(|st| {
                    let dur = p["durationSeconds"].as_i64()?;
                    let end_ts = st.timestamp() + dur;
                    let rem = end_ts - chrono::Utc::now().timestamp();
                    Some((if rem <= 0 { None } else { Some(rem as u64) }, Some(end_ts * 1000)))
                })
                .unwrap_or((None, None));
            Some(ActivePollInfo {
                id,
                title: p["title"].as_str().unwrap_or("").to_string(),
                total_votes,
                remaining_secs,
                ends_at_ms,
                points_cost: if p["settings"]["communityPointsVotes"]["isEnabled"]
                    .as_bool()
                    .unwrap_or(false)
                {
                    p["settings"]["communityPointsVotes"]["cost"].as_i64().unwrap_or(0)
                } else {
                    0
                },
                choices,
            })
        });

        let prediction = pred_res.ok().and_then(|d| {
            let ev = d["data"]["channel"]["activePredictionEvents"][0]
                .as_object()
                .or_else(|| d["data"]["channel"]["lockedPredictionEvents"][0].as_object())?;
            let id = ev.get("id")?.as_str()?.to_string();
            let title = ev.get("title")?.as_str()?.to_string();
            let status = ev.get("status").and_then(|v| v.as_str()).unwrap_or("ACTIVE").to_string();
            let outcomes: Vec<PredictionOutcomeInfo> = ev
                .get("outcomes")?
                .as_array()?
                .iter()
                .filter_map(|o| {
                    Some(PredictionOutcomeInfo {
                        id: o["id"].as_str()?.to_string(),
                        title: o["title"].as_str()?.to_string(),
                        color: o["color"].as_str().unwrap_or("BLUE").to_string(),
                        total_points: o["totalPoints"].as_u64().unwrap_or(0),
                        total_users: o["totalUsers"].as_u64().unwrap_or(0),
                    })
                })
                .collect();
            if outcomes.is_empty() {
                return None;
            }
            let self_bet_outcome_id = ev
                .get("self")
                .and_then(|s| s["prediction"]["outcome"]["id"].as_str())
                .map(String::from);
            let self_bet_points = ev
                .get("self")
                .and_then(|s| s["prediction"]["points"].as_u64())
                .unwrap_or(0);
            let winning_outcome_id = ev
                .get("winningOutcome")
                .and_then(|w| w["id"].as_str())
                .map(String::from);
            let ends_at_ms = if status == "ACTIVE" {
                ev.get("createdAt")
                    .and_then(|v| v.as_str())
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .and_then(|st| {
                        let win = ev.get("predictionWindowSeconds")?.as_i64()?;
                        Some((st.timestamp() + win) * 1000)
                    })
            } else {
                None
            };
            Some(ActivePredictionInfo {
                id,
                title,
                status,
                outcomes,
                self_bet_outcome_id,
                self_bet_points,
                ends_at_ms,
                winning_outcome_id,
            })
        });

        let hype_train = hype_res.ok().and_then(|d| {
            let ex = &d["data"]["channel"]["hypeTrain"]["execution"];
            if ex.is_null() {
                return None;
            }
            let prog = &ex["progress"];
            let level = prog["level"]["value"].as_u64().unwrap_or(0) as u32;
            if level == 0 {
                return None;
            }
            // Twitch GQL `progress.goal` is the real goal for the CURRENT level (matching `progress.progression`),
            // whereas `progress.level.goal` is the cumulative threshold from Level 1!
            let goal = prog["goal"]
                .as_u64()
                .filter(|&g| g > 0)
                .or_else(|| prog["level"]["goal"].as_u64().filter(|&g| g > 0))
                .unwrap_or(100);
            let progress = prog["progression"]
                .as_u64()
                .or_else(|| prog["total"].as_u64())
                .unwrap_or(0);
            let expires_at = ex["expiresAt"].as_str().map(String::from);
            let (expires_at_ms, remaining_secs) = expires_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| {
                    let ms = dt.timestamp_millis();
                    let rem = (dt.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64;
                    (Some(ms), rem)
                })
                .unwrap_or((None, 0));
            Some(ActiveHypeTrainInfo {
                id: ex["id"].as_str().unwrap_or("").to_string(),
                level,
                progress,
                goal,
                expires_at,
                expires_at_ms,
                remaining_secs,
                is_golden: ex["isGoldenKappaTrain"].as_bool().unwrap_or(false),
                is_treasure: ex["isTreasureTrain"].as_bool().unwrap_or(false),
            })
        });

        Ok(ActiveLiveEvents { poll, prediction, hype_train })
    }

    pub async fn vote_in_poll(&self, poll_id: &str, choice_id: &str, user_id: &str) -> Result<()> {
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required to vote"))?;
        let vote_id = format!(
            "{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        let input = json!({
            "pollID": poll_id,
            "choiceID": choice_id,
            "userID": user_id,
            "voteID": vote_id,
            "tokens": Value::Null,
        });
        let persisted = json!({
            "operationName": "ChannelPollContext_VoteInPoll",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "1280e27b0f3c7ae60b5714bd569771ea50635778473182e6e959e2dcfcc16e3c"
                }
            },
            "variables": { "input": input.clone() }
        });
        let mut data = self.gql_post(&persisted, use_android, Some(tok)).await?;
        if data.to_string().contains("PersistedQueryNotFound") {
            let raw = json!({
                "query": "mutation($input: VoteInPollInput!) { voteInPoll(input: $input) { poll { id } error { code } } }",
                "variables": { "input": input }
            });
            data = self.gql_post(&raw, use_android, Some(tok)).await?;
        }
        if let Some(code) = data["data"]["voteInPoll"]["error"]["code"].as_str() {
            return Err(anyhow!("Vote rejected: {code}"));
        }
        if let Some(err) = data["errors"][0]["message"].as_str() {
            return Err(anyhow!("{err}"));
        }
        Ok(())
    }

    pub async fn make_prediction(&self, event_id: &str, outcome_id: &str, points: i64) -> Result<()> {
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required to place a prediction"))?;
        let tx_id = format!(
            "{:016x}{:016x}",
            rand::random::<u64>(),
            rand::random::<u64>()
        );
        let input = json!({
            "eventID": event_id,
            "outcomeID": outcome_id,
            "points": points,
            "transactionID": tx_id,
        });
        let persisted = json!({
            "operationName": "MakePrediction",
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "b44682ecc88358817009f20e69d75081b1e58825bb40aa53d5dbadcc17c881d8"
                }
            },
            "variables": { "input": input.clone() }
        });
        let mut data = self.gql_post(&persisted, use_android, Some(tok)).await?;
        if data.to_string().contains("PersistedQueryNotFound") {
            let raw = json!({
                "query": "mutation($input: MakePredictionInput!) { makePrediction(input: $input) { prediction { id } error { code } } }",
                "variables": { "input": input }
            });
            data = self.gql_post(&raw, use_android, Some(tok)).await?;
        }
        if let Some(code) = data["data"]["makePrediction"]["error"]["code"].as_str() {
            return Err(anyhow!("Prediction rejected: {code}"));
        }
        if let Some(err) = data["errors"][0]["message"].as_str() {
            return Err(anyhow!("{err}"));
        }
        Ok(())
    }

    /// Fetches active & completed Twitch Drops inventory + Twitch Reward/Badge campaigns
    /// (such as sitewide Annual Recap / Purple Recap campaigns).
    pub async fn fetch_active_drops(&self, channel_login: &str) -> Result<Vec<ActiveDropInfo>> {
        let Some((tok, use_android)) = self.mutation_auth() else {
            return Ok(vec![]);
        };
        let clean_login = channel_login.trim().to_lowercase();
        let body = json!({
            "query": "query($login: String!) { targetChannel: user(login: $login) { id } currentUser { id dropCurrentSession(channelLogin: $login) { currentMinutesWatched requiredMinutesWatched dropID } inventory { dropCampaignsInProgress { id name endAt detailsURL accountLinkURL self { isAccountConnected } game { displayName } owner { name } timeBasedDrops { id name requiredMinutesWatched requiredSubs self { currentMinutesWatched isClaimed dropInstanceID } benefitEdges { benefit { name imageAssetURL distributionType } } } eventBasedDrops { id name benefitEdges { benefit { name imageAssetURL distributionType } } } } completedRewardCampaigns { id name brand summary externalURL endsAt image { image1xURL } rewards { id name thumbnailImage { image1xURL } } } gameEventDrops { id name imageURL totalCount lastAwardedAt game { displayName } } } } rewardCampaignsAvailableToUser { id name brand status summary instructions externalURL aboutURL startsAt endsAt isSitewide game { displayName } image { image1xURL image2xURL } rewards { id name earnableUntil thumbnailImage { image1xURL } bannerImage { image1xURL } } unlockRequirements { subsGoal minuteWatchedGoal } } }",
            "variables": { "login": clean_login }
        });
        let data = self.gql_post(&body, use_android, Some(tok)).await?;
        let mut out = Vec::new();
        let current_user_id = data["data"]["currentUser"]["id"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let target_channel_id = data["data"]["targetChannel"]["id"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let active_drop_id = data["data"]["currentUser"]["dropCurrentSession"]["dropID"]
            .as_str()
            .unwrap_or("");
        let now_secs = chrono::Utc::now().timestamp();
        let claim_grace_secs: i64 = 24 * 3600;
        let mut expired_skipped = 0usize;
        let mut completed_rc_ids = std::collections::HashSet::<String>::new();

        if let Some(done_rcs) = data["data"]["currentUser"]["inventory"]["completedRewardCampaigns"].as_array() {
            for rc in done_rcs {
                if let Some(cid) = rc["id"].as_str().filter(|s| !s.is_empty()) {
                    completed_rc_ids.insert(cid.to_string());
                }
            }
        }

        if let Some(camps) = data["data"]["currentUser"]["inventory"]["dropCampaignsInProgress"].as_array() {
            for camp in camps {
                let camp_name = camp["name"].as_str().unwrap_or("Drop").to_string();
                let game_name = camp["game"]["displayName"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| camp["owner"]["name"].as_str())
                    .unwrap_or("")
                    .to_string();
                let end_at = camp["endAt"].as_str().map(String::from);
                let details_url = camp["detailsURL"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let is_account_connected = camp["self"]["isAccountConnected"]
                    .as_bool()
                    .unwrap_or(true);
                let account_link_url = camp["accountLinkURL"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                // Exact XtraPlus GraphQLRepository.kt rule: skip campaigns expired > 24h ago (unclaimable on Twitch!)
                let is_expired = end_at
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| now_secs > dt.timestamp() + claim_grace_secs)
                    .unwrap_or(false);
                if is_expired {
                    expired_skipped += 1;
                    continue;
                }
                if let Some(drops) = camp["timeBasedDrops"].as_array() {
                    for d in drops {
                        let id = d["id"].as_str().unwrap_or("").to_string();
                        let req_min = d["requiredMinutesWatched"].as_u64().unwrap_or(0);
                        let req_subs = d["requiredSubs"].as_u64().unwrap_or(0);
                        let cur_min = d["self"]["currentMinutesWatched"].as_u64().unwrap_or(0);
                        let claimed = d["self"]["isClaimed"].as_bool().unwrap_or(false);
                        let drop_instance_id = d["self"]["dropInstanceID"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        if req_min == 0 && (req_subs > 0 || d["benefitEdges"][0]["benefit"].is_null()) {
                            continue;
                        }
                        let benefit = &d["benefitEdges"][0]["benefit"];
                        let dist_type = benefit["distributionType"].as_str().unwrap_or("");
                        let is_badge = dist_type.eq_ignore_ascii_case("BADGE");
                        let title = benefit["name"]
                            .as_str()
                            .or_else(|| d["name"].as_str())
                            .unwrap_or(&camp_name)
                            .to_string();
                        let image_url = benefit["imageAssetURL"].as_str().map(String::from);
                        out.push(ActiveDropInfo {
                            id: id.clone(),
                            drop_instance_id,
                            campaign_name: camp_name.clone(),
                            game_name: game_name.clone(),
                            title,
                            current_minutes: cur_min,
                            required_minutes: req_min,
                            is_active_here: !active_drop_id.is_empty() && active_drop_id == id,
                            is_claimed: claimed,
                            is_account_connected: if is_badge { true } else { is_account_connected },
                            account_link_url: account_link_url.clone(),
                            end_at: end_at.clone(),
                            image_url,
                            drop_kind: if is_badge { "badge".into() } else { "time".into() },
                            summary: None,
                            details_url: details_url.clone(),
                            repeat_current: 0,
                            repeat_total: 0,
                            day_complete: false,
                        });
                    }
                }
                if let Some(ev_drops) = camp["eventBasedDrops"].as_array() {
                    for d in ev_drops {
                        let id = d["id"].as_str().unwrap_or("").to_string();
                        if id.is_empty() || out.iter().any(|x| x.id == id) {
                            continue;
                        }
                        let benefit = &d["benefitEdges"][0]["benefit"];
                        let dist_type = benefit["distributionType"].as_str().unwrap_or("");
                        let title = benefit["name"]
                            .as_str()
                            .or_else(|| d["name"].as_str())
                            .unwrap_or(&camp_name)
                            .to_string();
                        let image_url = benefit["imageAssetURL"].as_str().map(String::from);
                        out.push(ActiveDropInfo {
                            id,
                            drop_instance_id: None,
                            campaign_name: camp_name.clone(),
                            game_name: game_name.clone(),
                            title,
                            current_minutes: 0,
                            required_minutes: 0,
                            is_active_here: false,
                            is_claimed: false,
                            is_account_connected: true,
                            account_link_url: account_link_url.clone(),
                            end_at: end_at.clone(),
                            image_url,
                            drop_kind: if dist_type.eq_ignore_ascii_case("BADGE") {
                                "badge".into()
                            } else {
                                "event".into()
                            },
                            summary: None,
                            details_url: details_url.clone(),
                            repeat_current: 0,
                            repeat_total: 0,
                            day_complete: false,
                        });
                    }
                }
            }
        }

        // Twitch Drops V3 / Multi-day & Sitewide Badge campaigns on the watched channel
        // (e.g., Annual Recap 2026 / Purple Recap, Pokemon Evolutions, etc.).
        // Uses Android TV Client-ID (`use_android = true`) so Twitch does not reject with IntegrityCheckFailed.
        let mut badge_campaigns_cnt = 0usize;
        if use_android && !target_channel_id.is_empty() {
            let v3_body = json!({
                "query": "query($channelID: ID!) { channelDropCampaignsProgress(channelID: $channelID) { id name brandName status detailsURL imageURL endAt owner { name } game { displayName } rewardGroups { id name progressCriteria { requirementType isAutoProgressable requirements { minutesWatched subs } repeatableConfig { repeatableTimes shouldCompleteAllRepeatsToEarn } } self { status currentMinutesWatched grantCount nextEligibleAt currentWindow { startedAt expiresAt } } rewards { id name thumbnailURL distributionType isAccountConnected accountLinkURL } } } }",
                "variables": { "channelID": target_channel_id }
            });
            if let Ok(v3_data) = self.gql_post(&v3_body, true, Some(tok)).await {
                if let Some(v3_camps) = v3_data["data"]["channelDropCampaignsProgress"].as_array() {
                    for camp in v3_camps {
                        let camp_id = camp["id"].as_str().unwrap_or("");
                        if camp_id.is_empty() {
                            continue;
                        }
                        let camp_status = camp["status"].as_str().unwrap_or("ACTIVE");
                        if camp_status.eq_ignore_ascii_case("EXPIRED") || camp_status.eq_ignore_ascii_case("DISABLED") {
                            continue;
                        }
                        let end_at = camp["endAt"].as_str().map(String::from);
                        let is_expired = end_at
                            .as_deref()
                            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                            .map(|dt| now_secs > dt.timestamp() + claim_grace_secs)
                            .unwrap_or(false);
                        if is_expired {
                            expired_skipped += 1;
                            continue;
                        }
                        let camp_name = camp["name"].as_str().unwrap_or("Campagne Twitch").to_string();
                        let brand_name = camp["brandName"].as_str().unwrap_or("").trim();
                        let game_name = if !brand_name.is_empty() {
                            brand_name.to_string()
                        } else {
                            camp["game"]["displayName"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .or_else(|| camp["owner"]["name"].as_str().filter(|s| !s.is_empty()))
                                .unwrap_or("Twitch")
                                .to_string()
                        };
                        let details_url = camp["detailsURL"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from);
                        let camp_img = camp["imageURL"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from);

                        let Some(rgs) = camp["rewardGroups"].as_array() else {
                            continue;
                        };
                        for rg in rgs {
                            let rg_id = rg["id"].as_str().unwrap_or("");
                            if rg_id.is_empty() {
                                continue;
                            }
                            let req_type = rg["progressCriteria"]["requirementType"].as_str().unwrap_or("");
                            if !req_type.eq_ignore_ascii_case("WATCH") {
                                continue;
                            }
                            let self_obj = &rg["self"];
                            let is_auto = rg["progressCriteria"]["isAutoProgressable"]
                                .as_bool()
                                .unwrap_or(true);
                            let rep_total = rg["progressCriteria"]["repeatableConfig"]["repeatableTimes"]
                                .as_u64()
                                .unwrap_or(0) as u32;
                            let should_complete_all = rg["progressCriteria"]["repeatableConfig"]
                                ["shouldCompleteAllRepeatsToEarn"]
                                .as_bool()
                                .unwrap_or(false);
                            // Skip locked prerequisite tiers (e.g. Gold Recap before Purple Recap) & unselected opt-in collections (e.g. Pokemon starters)
                            if self_obj.is_null() && (!is_auto || rep_total > 1) {
                                continue;
                            }
                            let rg_status = self_obj["status"].as_str().unwrap_or("IN_PROGRESS");
                            if rg_status.eq_ignore_ascii_case("EXPIRED") {
                                continue;
                            }
                            let req_min = rg["progressCriteria"]["requirements"]["minutesWatched"]
                                .as_u64()
                                .unwrap_or(0);
                            let cur_min = self_obj["currentMinutesWatched"].as_u64().unwrap_or(0);
                            let grant_count = self_obj["grantCount"].as_u64().unwrap_or(0) as u32;
                            let is_claimed = rg_status.eq_ignore_ascii_case("CLAIMED")
                                || rg_status.eq_ignore_ascii_case("FULFILLED");
                            let is_claimable = rg_status.eq_ignore_ascii_case("CLAIMABLE")
                                && (!should_complete_all || rep_total <= 1 || grant_count >= rep_total);
                            let day_complete = rep_total > 1
                                && !is_claimed
                                && !is_claimable
                                && req_min > 0
                                && cur_min >= req_min
                                && grant_count < rep_total;

                            let first_rw = rg["rewards"].as_array().and_then(|a| a.first());
                            let dist_type = first_rw
                                .and_then(|r| r["distributionType"].as_str())
                                .unwrap_or("BADGE");
                            let title = first_rw
                                .and_then(|r| r["name"].as_str())
                                .filter(|s| !s.is_empty())
                                .or_else(|| rg["name"].as_str().filter(|s| !s.is_empty()))
                                .unwrap_or(&camp_name)
                                .to_string();
                            let image_url = first_rw
                                .and_then(|r| r["thumbnailURL"].as_str())
                                .filter(|s| !s.is_empty())
                                .map(String::from)
                                .or_else(|| camp_img.clone());
                            // Per Twitch DropsPanel rules: only DIRECT_ENTITLEMENT requires an external linked game account
                            let needs_link = dist_type.eq_ignore_ascii_case("DIRECT_ENTITLEMENT");
                            let is_account_connected = if needs_link {
                                first_rw
                                    .and_then(|r| r["isAccountConnected"].as_bool())
                                    .unwrap_or(true)
                            } else {
                                true
                            };
                            let account_link_url = first_rw
                                .and_then(|r| r["accountLinkURL"].as_str())
                                .filter(|s| !s.is_empty())
                                .map(String::from);

                            let drop_kind = if dist_type.eq_ignore_ascii_case("BADGE")
                                || dist_type.eq_ignore_ascii_case("POOL")
                            {
                                "badge".to_string()
                            } else if dist_type.eq_ignore_ascii_case("EMOTE")
                                || dist_type.eq_ignore_ascii_case("CODE")
                            {
                                "event".to_string()
                            } else {
                                "time".to_string()
                            };

                            // Avoid duplicating standard Drops already returned in dropCampaignsInProgress
                            let title_lc = title.to_lowercase();
                            if out.iter().any(|x| {
                                x.id == rg_id
                                    || (x.title.to_lowercase() == title_lc && x.is_claimed == is_claimed)
                            }) {
                                continue;
                            }

                            let drop_instance_id = if is_claimable && !current_user_id.is_empty() {
                                Some(format!("{current_user_id}#{camp_id}#{rg_id}"))
                            } else {
                                None
                            };

                            if !is_claimed {
                                badge_campaigns_cnt += 1;
                            }
                            out.push(ActiveDropInfo {
                                id: format!("v3:{rg_id}"),
                                drop_instance_id,
                                campaign_name: camp_name.clone(),
                                game_name: game_name.clone(),
                                title,
                                current_minutes: cur_min,
                                required_minutes: req_min,
                                is_active_here: !is_claimed,
                                is_claimed,
                                is_account_connected,
                                account_link_url,
                                end_at: end_at.clone(),
                                image_url,
                                drop_kind,
                                summary: None,
                                details_url: details_url.clone(),
                                repeat_current: grant_count,
                                repeat_total: rep_total,
                                day_complete,
                            });
                        }
                    }
                }
            }
        }

        // Legacy Twitch Reward / Badge Campaigns (kept as fallback for non-V3 sitewide ACTIVE campaigns)
        if let Some(rcs) = data["data"]["rewardCampaignsAvailableToUser"].as_array() {
            for rc in rcs {
                let camp_id = rc["id"].as_str().unwrap_or("");
                if camp_id.is_empty() || completed_rc_ids.contains(camp_id) {
                    continue;
                }
                let status = rc["status"].as_str().unwrap_or("ACTIVE");
                if !status.is_empty() && !status.eq_ignore_ascii_case("ACTIVE") {
                    continue;
                }
                let end_at = rc["endsAt"].as_str().map(String::from);
                let is_expired = end_at
                    .as_deref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| now_secs > dt.timestamp() + claim_grace_secs)
                    .unwrap_or(false);
                if is_expired {
                    expired_skipped += 1;
                    continue;
                }
                let subs_goal = rc["unlockRequirements"]["subsGoal"].as_u64().unwrap_or(0);
                let min_goal = rc["unlockRequirements"]["minuteWatchedGoal"].as_u64().unwrap_or(0);
                // Skip pure paid-subscription promos (keep watch-time & free sitewide badge campaigns)
                if subs_goal > 0 && min_goal == 0 {
                    continue;
                }
                let camp_name = rc["name"].as_str().unwrap_or("Campagne Twitch").to_string();
                let brand = rc["brand"].as_str().unwrap_or("").to_string();
                let is_sitewide = rc["isSitewide"].as_bool().unwrap_or(false);
                let game_name = rc["game"]["displayName"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .unwrap_or_else(|| if !brand.is_empty() { brand.clone() } else { "Twitch".into() });
                let summary = rc["summary"]
                    .as_str()
                    .or_else(|| rc["instructions"].as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let details_url = rc["externalURL"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| rc["aboutURL"].as_str().filter(|s| !s.is_empty()))
                    .map(String::from);
                let camp_img = rc["image"]["image2xURL"]
                    .as_str()
                    .or_else(|| rc["image"]["image1xURL"].as_str())
                    .map(String::from);
                let rewards = rc["rewards"].as_array().cloned().unwrap_or_default();
                let is_badge_camp = is_sitewide
                    || brand.eq_ignore_ascii_case("Twitch")
                    || camp_name.to_lowercase().contains("recap")
                    || camp_name.to_lowercase().contains("badge");
                let drop_kind = if is_badge_camp { "badge".to_string() } else { "event".to_string() };

                if rewards.is_empty() {
                    let id = format!("rc:{camp_id}");
                    if !out.iter().any(|x| x.id == id || x.campaign_name.eq_ignore_ascii_case(&camp_name)) {
                        badge_campaigns_cnt += 1;
                        out.push(ActiveDropInfo {
                            id,
                            drop_instance_id: None,
                            campaign_name: camp_name.clone(),
                            game_name: game_name.clone(),
                            title: camp_name.clone(),
                            current_minutes: 0,
                            required_minutes: min_goal,
                            is_active_here: is_sitewide && !clean_login.is_empty(),
                            is_claimed: false,
                            is_account_connected: true,
                            account_link_url: None,
                            end_at: end_at.clone(),
                            image_url: camp_img.clone(),
                            drop_kind: drop_kind.clone(),
                            summary: summary.clone(),
                            details_url: details_url.clone(),
                            repeat_current: 0,
                            repeat_total: 0,
                            day_complete: false,
                        });
                    }
                } else {
                    for (idx, rw) in rewards.iter().enumerate() {
                        let rw_id = rw["id"].as_str().unwrap_or("");
                        let id = if rw_id.is_empty() {
                            format!("rc:{camp_id}:{idx}")
                        } else {
                            format!("rc:{camp_id}:{rw_id}")
                        };
                        let title = rw["name"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&camp_name)
                            .to_string();
                        if out.iter().any(|x| x.id == id || x.title.eq_ignore_ascii_case(&title)) {
                            continue;
                        }
                        let image_url = rw["thumbnailImage"]["image1xURL"]
                            .as_str()
                            .or_else(|| rw["bannerImage"]["image1xURL"].as_str())
                            .map(String::from)
                            .or_else(|| camp_img.clone());
                        badge_campaigns_cnt += 1;
                        out.push(ActiveDropInfo {
                            id,
                            drop_instance_id: None,
                            campaign_name: camp_name.clone(),
                            game_name: game_name.clone(),
                            title,
                            current_minutes: 0,
                            required_minutes: min_goal,
                            is_active_here: is_sitewide && !clean_login.is_empty(),
                            is_claimed: false,
                            is_account_connected: true,
                            account_link_url: None,
                            end_at: rw["earnableUntil"]
                                .as_str()
                                .map(String::from)
                                .or_else(|| end_at.clone()),
                            image_url,
                            drop_kind: drop_kind.clone(),
                            summary: summary.clone(),
                            details_url: details_url.clone(),
                            repeat_current: 0,
                            repeat_total: 0,
                            day_complete: false,
                        });
                    }
                }
            }
        }

        // Completed Twitch Reward / Badge campaigns
        if let Some(done_rcs) = data["data"]["currentUser"]["inventory"]["completedRewardCampaigns"].as_array() {
            for rc in done_rcs.iter().take(15) {
                let camp_id = rc["id"].as_str().unwrap_or("");
                if camp_id.is_empty() {
                    continue;
                }
                let camp_name = rc["name"].as_str().unwrap_or("Campagne Twitch").to_string();
                let brand = rc["brand"].as_str().unwrap_or("Twitch").to_string();
                let camp_img = rc["image"]["image1xURL"].as_str().map(String::from);
                let details_url = rc["externalURL"].as_str().filter(|s| !s.is_empty()).map(String::from);
                let summary = rc["summary"].as_str().filter(|s| !s.is_empty()).map(String::from);
                let rewards = rc["rewards"].as_array().cloned().unwrap_or_default();
                let first_rw = rewards.first();
                let title = first_rw
                    .and_then(|r| r["name"].as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&camp_name)
                    .to_string();
                let image_url = first_rw
                    .and_then(|r| r["thumbnailImage"]["image1xURL"].as_str())
                    .map(String::from)
                    .or(camp_img);
                let id = format!("rc-done:{camp_id}");
                if out.iter().any(|x| x.id == id || (x.is_claimed && x.title.eq_ignore_ascii_case(&title))) {
                    continue;
                }
                out.push(ActiveDropInfo {
                    id,
                    drop_instance_id: None,
                    campaign_name: camp_name,
                    game_name: brand,
                    title,
                    current_minutes: 1,
                    required_minutes: 1,
                    is_active_here: false,
                    is_claimed: true,
                    is_account_connected: true,
                    account_link_url: None,
                    end_at: rc["endsAt"].as_str().map(String::from),
                    image_url,
                    drop_kind: "badge".into(),
                    summary,
                    details_url,
                    repeat_current: 0,
                    repeat_total: 0,
                    day_complete: false,
                });
            }
        }

        // Also append recently claimed/awarded drops from inventory so user sees completed drops too!
        if let Some(awarded) = data["data"]["currentUser"]["inventory"]["gameEventDrops"].as_array() {
            for g in awarded.iter().take(25) {
                let id = g["id"].as_str().unwrap_or("").to_string();
                let title = g["name"].as_str().unwrap_or("Drop Reward").to_string();
                if id.is_empty() || out.iter().any(|x| x.id == id || (x.is_claimed && x.title.eq_ignore_ascii_case(&title))) {
                    continue;
                }
                let game_name = g["game"]["displayName"].as_str().unwrap_or("").to_string();
                out.push(ActiveDropInfo {
                    id,
                    drop_instance_id: None,
                    campaign_name: game_name.clone(),
                    game_name,
                    title,
                    current_minutes: 1,
                    required_minutes: 1,
                    is_active_here: false,
                    is_claimed: true,
                    is_account_connected: true,
                    account_link_url: None,
                    end_at: g["lastAwardedAt"].as_str().map(String::from),
                    image_url: g["imageURL"].as_str().map(String::from),
                    drop_kind: "time".into(),
                    summary: None,
                    details_url: None,
                    repeat_current: 0,
                    repeat_total: 0,
                    day_complete: false,
                });
            }
        }
        out.sort_by_key(|d| {
            let is_multi_day = d.repeat_total > 1;
            let is_complete = if is_multi_day {
                !d.day_complete && d.repeat_current >= d.repeat_total
            } else {
                d.required_minutes > 0 && d.current_minutes >= d.required_minutes
            };
            let ready_claimable = !d.is_claimed && is_complete && d.is_account_connected;
            let ready_need_link = !d.is_claimed && is_complete && !d.is_account_connected;
            let is_passive_campaign = d.drop_kind != "time" && d.current_minutes == 0 && d.repeat_current == 0;
            (
                d.is_claimed,
                !ready_claimable,
                !d.is_active_here,
                is_passive_campaign,
                !ready_need_link,
                d.required_minutes.saturating_sub(d.current_minutes),
            )
        });
        if !out.is_empty() || expired_skipped > 0 {
            let active_cnt = out.iter().filter(|d| !d.is_claimed).count();
            let claimed_cnt = out.iter().filter(|d| d.is_claimed).count();
            xtra_core::diag::info(
                "POINTS",
                format!(
                    "[{channel_login}] Inventaire Drops: en_cours={active_cnt} (badges={badge_campaigns_cnt}) · récupérés={claimed_cnt} · expirés_ignorés={expired_skipped}"
                ),
            );
        }
        Ok(out)
    }

    /// Claims a completed 100% Twitch Drop via `DropsPage_ClaimDropRewards` using Android TV Client-ID (`code_token`)
    /// so Twitch does NOT reject with `IntegrityCheckFailed`!
    pub async fn claim_drop_reward(&self, drop_instance_id: &str) -> Result<String> {
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required to claim Drops"))?;
        let make_persisted = |hash: &str| {
            json!({
                "operationName": "DropsPage_ClaimDropRewards",
                "extensions": {
                    "persistedQuery": {
                        "version": 1,
                        "sha256Hash": hash
                    }
                },
                "variables": {
                    "input": { "dropInstanceID": drop_instance_id }
                }
            })
        };
        let mut data = self
            .gql_post(
                &make_persisted("a455deea71bdc9015b78eb49f4acfbce8baa7ccbedd28e549bb025bd0f751930"),
                use_android,
                Some(tok),
            )
            .await?;
        if data.to_string().contains("PersistedQueryNotFound") {
            data = self
                .gql_post(
                    &make_persisted("2f884fa187b8fadb2a49db0adc033e636f7b6aaee6e76de1e2bba9a7baf0daf6"),
                    use_android,
                    Some(tok),
                )
                .await?;
        }
        if data.to_string().contains("PersistedQueryNotFound") {
            let raw = json!({
                "query": "mutation($input: ClaimDropRewardsInput!) { claimDropRewards(input: $input) { status } }",
                "variables": { "input": { "dropInstanceID": drop_instance_id } }
            });
            data = self.gql_post(&raw, use_android, Some(tok)).await?;
        }

        if let Some(err_msg) = data["errors"][0]["message"].as_str() {
            let err_code = data["errors"][0]["extensions"]["code"].as_str().unwrap_or("");
            xtra_core::diag::warn(
                "POINTS",
                format!("Claim Drop ({drop_instance_id}) android={use_android} -> ERR {err_code}: {err_msg}"),
            );
            if err_code == "IntegrityCheckFailed" || err_msg.contains("integrity") {
                return Err(anyhow!(
                    "TV Code sign-in required in Settings -> Accounts to claim Drops (Twitch integrity check)."
                ));
            }
            return Err(anyhow!("Twitch rejected the Drop claim: {err_msg}"));
        }

        let status = data["data"]["claimDropRewards"]["status"]
            .as_str()
            .unwrap_or("UNKNOWN")
            .to_string();
        xtra_core::diag::info(
            "POINTS",
            format!("Claim Drop ({drop_instance_id}) android={use_android} -> {status}"),
        );
        if status == "ELIGIBLE_FOR_ALL" || status == "DROP_INSTANCE_ALREADY_CLAIMED" {
            Ok(status)
        } else {
            Err(anyhow!("Unable to claim this Drop ({status}) — campaign may have expired."))
        }
    }

    /// Fetches Twitch Viewer Card info when clicking a username in chat (avatar, created_at, follow date, badges).
    pub async fn fetch_viewer_card(&self, login: &str, channel_id: &str) -> Result<ViewerCardInfo> {
        let tok = self.web_token.as_deref().or(self.code_token.as_deref());
        let clean = login.trim().to_lowercase();
        let body = json!({
            "query": "query($login: String!, $targetId: ID) { user(login: $login, lookupType: ALL) { id login displayName description createdAt profileImageURL(width: 300) bannerImageURL follow(targetID: $targetId) { followedAt } displayBadges { setID version title imageURL(size: DOUBLE) } self { follower { followedAt } } } }",
            "variables": {
                "login": clean,
                "targetId": if channel_id.is_empty() { Value::Null } else { json!(channel_id) }
            }
        });
        let data = self.gql_post(&body, false, tok).await?;
        let u = &data["data"]["user"];
        let id = u["id"].as_str().unwrap_or("").to_string();
        if id.is_empty() {
            return Err(anyhow!("User not found"));
        }
        let badges = u["displayBadges"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|b| {
                        Some(ViewerBadgeInfo {
                            title: b["title"].as_str().unwrap_or("").to_string(),
                            image_url: b["imageURL"].as_str()?.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(ViewerCardInfo {
            id,
            login: u["login"].as_str().unwrap_or(&clean).to_string(),
            display_name: u["displayName"].as_str().unwrap_or(&clean).to_string(),
            avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
            banner_url: u["bannerImageURL"].as_str().unwrap_or("").to_string(),
            description: u["description"].as_str().unwrap_or("").to_string(),
            created_at: u["createdAt"].as_str().map(String::from),
            followed_channel_at: u["follow"]["followedAt"].as_str().map(String::from),
            self_follows_user: !u["self"]["follower"].is_null(),
            badges,
        })
    }

    /// Fetches Twitch Whisper threads for the logged-in account (verified live against Twitch GQL schema!).
    pub async fn fetch_whisper_threads(&self) -> Result<Vec<WhisperThreadInfo>> {
        let mut attempts: Vec<(&str, bool)> = Vec::new();
        if let Some(tok) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            attempts.push((tok, true));
        }
        if let Some(tok) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            attempts.push((tok, false));
        }
        if attempts.is_empty() {
            return Err(anyhow!("Sign in required for Whispers"));
        }

        static WHISPER_UNREAD_FIELD_UNSUPPORTED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);

        let body_ext = json!({
            "query": "query { currentUser { id whisperThreads(first: 25) { edges { node { id isMuted unreadCount lastReadMessage { id } lastMessage { id content { content } sentAt from { id login displayName } } participants { id login displayName profileImageURL(width: 70) } } } } } }"
        });
        let body_base = json!({
            "query": "query { currentUser { id whisperThreads(first: 25) { edges { node { id isMuted lastMessage { id content { content } sentAt from { id login displayName } } participants { id login displayName profileImageURL(width: 70) } } } } } }"
        });

        let mut last_err = String::new();
        for (tok, use_android) in attempts {
            let try_ext = !WHISPER_UNREAD_FIELD_UNSUPPORTED
                .load(std::sync::atomic::Ordering::Relaxed);
            let mut data = match self
                .gql_post(if try_ext { &body_ext } else { &body_base }, use_android, Some(tok))
                .await
            {
                Ok(d) => d,
                Err(_) => continue,
            };
            if try_ext && data["errors"][0]["message"].as_str().is_some() {
                let err_msg = data["errors"][0]["message"].as_str().unwrap_or("");
                if err_msg.contains("Cannot query field") {
                    WHISPER_UNREAD_FIELD_UNSUPPORTED
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    match self.gql_post(&body_base, use_android, Some(tok)).await {
                        Ok(d2) => data = d2,
                        Err(_) => continue,
                    }
                }
            }
            if let Some(err) = data["errors"][0]["message"].as_str() {
                last_err = err.to_string();
                xtra_core::diag::warn(
                    "APP",
                    format!("[whispers] GQL threads err (android={use_android}): {err}"),
                );
                continue;
            }
            let my_id = data["data"]["currentUser"]["id"].as_str().unwrap_or("");
            let mut out = Vec::new();
            if let Some(edges) = data["data"]["currentUser"]["whisperThreads"]["edges"].as_array() {
                for e in edges {
                    let n = &e["node"];
                    let Some(id) = n["id"].as_str() else { continue };
                    let peer = n["participants"]
                        .as_array()
                        .and_then(|arr| {
                            arr.iter()
                                .find(|p| p["id"].as_str().unwrap_or("") != my_id)
                                .or_else(|| arr.first())
                        });
                    let peer_id = peer.and_then(|p| p["id"].as_str()).unwrap_or("").to_string();
                    let peer_login = peer.and_then(|p| p["login"].as_str()).unwrap_or("").to_string();
                    let peer_name = peer
                        .and_then(|p| p["displayName"].as_str())
                        .unwrap_or(&peer_login)
                        .to_string();
                    let peer_avatar = peer
                        .and_then(|p| p["profileImageURL"].as_str())
                        .unwrap_or("")
                        .to_string();
                    let last_msg_id = n["lastMessage"]["id"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    let last_from_id = n["lastMessage"]["from"]["id"]
                        .as_str()
                        .unwrap_or("");
                    let last_message_from_me = !my_id.is_empty() && last_from_id == my_id;
                    let gql_unread = n["unreadCount"].as_u64().unwrap_or(0) as u32;
                    let unread_by_read_id = match n["lastReadMessage"]["id"].as_str() {
                        Some(read_id)
                            if !last_msg_id.is_empty()
                                && !last_message_from_me
                                && read_id != last_msg_id =>
                        {
                            1
                        }
                        _ => 0,
                    };
                    let unread_count = gql_unread.max(unread_by_read_id);
                    out.push(WhisperThreadInfo {
                        id: id.to_string(),
                        peer_id,
                        peer_login,
                        peer_name,
                        peer_avatar,
                        unread_count,
                        last_message: n["lastMessage"]["content"]["content"]
                            .as_str()
                            .unwrap_or("")
                            .to_string(),
                        last_message_id: last_msg_id,
                        last_message_from_me,
                        last_updated_at: n["lastMessage"]["sentAt"]
                            .as_str()
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
            out.sort_by(|a, b| b.last_updated_at.cmp(&a.last_updated_at));
            xtra_core::diag::info(
                "APP",
                format!("[whispers] {} conversations chargées (android={use_android})", out.len()),
            );
            if !out.is_empty() || last_err.is_empty() {
                return Ok(out);
            }
        }
        if !last_err.is_empty() {
            return Err(anyhow!("Whispers error: {last_err}"));
        }
        Ok(vec![])
    }

    pub async fn fetch_whisper_messages(&self, thread_id: &str) -> Result<Vec<WhisperMessageInfo>> {
        let mut attempts: Vec<(&str, bool)> = Vec::new();
        if let Some(tok) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            attempts.push((tok, true));
        }
        if let Some(tok) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            attempts.push((tok, false));
        }
        if attempts.is_empty() {
            return Err(anyhow!("Sign in required"));
        }
        let body = json!({
            "query": "query($id: ID!) { whisperThread(id: $id) { messages(first: 40) { edges { node { id content { content } sentAt from { id login displayName } } } } } }",
            "variables": { "id": thread_id }
        });
        for (tok, use_android) in attempts {
            let Ok(data) = self.gql_post(&body, use_android, Some(tok)).await else {
                continue;
            };
            if let Some(err) = data["errors"][0]["message"].as_str() {
                xtra_core::diag::warn(
                    "APP",
                    format!("[whispers] GQL messages err (android={use_android}): {err}"),
                );
                continue;
            }
            let mut out = Vec::new();
            if let Some(edges) = data["data"]["whisperThread"]["messages"]["edges"].as_array() {
                for e in edges {
                    let n = &e["node"];
                    let Some(id) = n["id"].as_str() else { continue };
                    out.push(WhisperMessageInfo {
                        id: id.to_string(),
                        from_id: n["from"]["id"].as_str().unwrap_or("").to_string(),
                        from_login: n["from"]["login"].as_str().unwrap_or("").to_string(),
                        from_name: n["from"]["displayName"].as_str().unwrap_or("").to_string(),
                        body: n["content"]["content"].as_str().unwrap_or("").to_string(),
                        sent_at: n["sentAt"].as_str().unwrap_or("").to_string(),
                    });
                }
            }
            out.reverse();
            return Ok(out);
        }
        Ok(vec![])
    }

    /// Sends a Twitch Whisper (tries Helix `/helix/whispers` with Code TV token, then GQL `sendWhisper` with Android TV / Web token).
    pub async fn send_whisper(
        &self,
        from_user_id: &str,
        to_user_id: &str,
        message: &str,
    ) -> Result<()> {
        let clean = message.trim();
        if clean.is_empty() || to_user_id.is_empty() {
            return Err(anyhow!("Empty message or recipient"));
        }
        let mut helix_rejection: Option<String> = None;
        if let Some(code_tok) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            let url = format!(
                "https://api.twitch.tv/helix/whispers?from_user_id={from_user_id}&to_user_id={to_user_id}"
            );
            let resp = self
                .http
                .post(&url)
                .header("Client-Id", &self.android_client_id)
                .header("Authorization", format!("Bearer {code_tok}"))
                .json(&json!({ "message": clean }))
                .send()
                .await;
            if let Ok(r) = resp {
                let status = r.status();
                if status.is_success() {
                    return Ok(());
                }
                let status_code = status.as_u16();
                let raw_body = r.text().await.unwrap_or_default();
                let parsed_msg = serde_json::from_str::<serde_json::Value>(&raw_body)
                    .ok()
                    .and_then(|v| v["message"].as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| raw_body.trim().to_string());
                if !parsed_msg.is_empty() {
                    xtra_core::diag::warn(
                        "APP",
                        format!("[whispers] Helix send HTTP {status_code}: {parsed_msg}"),
                    );
                    let low = parsed_msg.to_ascii_lowercase();
                    let is_auth_or_scope = status_code == 401
                        || low.contains("missing scope")
                        || low.contains("invalid oauth")
                        || low.contains("client-id")
                        || low.contains("unauthorized");
                    if !is_auth_or_scope {
                        if status_code == 400 || status_code == 429 {
                            return Err(anyhow!("Whisper rejected ({status_code}): {parsed_msg}"));
                        }
                        helix_rejection = Some(format!("Whisper rejected ({status_code}): {parsed_msg}"));
                    }
                }
            }
        }
        let (tok, use_android) = self
            .mutation_auth()
            .ok_or_else(|| anyhow!("Sign in required to send Whispers"))?;
        let nonce = format!("{:016x}", rand::random::<u64>());
        let body = json!({
            "query": "mutation($input: SendWhisperInput!) { sendWhisper(input: $input) { message { id } error { code } } }",
            "variables": {
                "input": {
                    "message": clean,
                    "nonce": nonce,
                    "recipientUserID": to_user_id
                }
            }
        });
        let data = match self.gql_post(&body, use_android, Some(tok)).await {
            Ok(d) => d,
            Err(e) => {
                if let Some(rej) = helix_rejection {
                    return Err(anyhow!("{rej}"));
                }
                return Err(e);
            }
        };
        if let Some(code) = data["data"]["sendWhisper"]["error"]["code"].as_str() {
            xtra_core::diag::warn("APP", format!("[whispers] GQL sendWhisper rejected: {code}"));
            return Err(anyhow!("Whisper rejected: {code}"));
        }
        if let Some(err) = data["errors"][0]["message"].as_str() {
            xtra_core::diag::warn("APP", format!("[whispers] GQL sendWhisper error: {err}"));
            if let Some(rej) = helix_rejection {
                return Err(anyhow!("{rej}"));
            }
            return Err(anyhow!("{err}"));
        }
        if data["data"]["sendWhisper"]["message"]["id"].as_str().is_none() {
            if let Some(rej) = helix_rejection {
                return Err(anyhow!("{rej}"));
            }
        }
        Ok(())
    }

    /// Fetches offline followed channels using XtraPlus's exact `ChannelFollows` persisted query
    /// (`data.user.follows.edges`) with `user { follows }` fallback!
    pub async fn fetch_followed_offline_channels(&self, limit: usize) -> Result<Vec<OfflineFollowedChannel>> {
        let mut attempts: Vec<(&str, bool)> = Vec::new();
        if let Some(tok) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            attempts.push((tok, true));
            attempts.push((tok, false));
        }
        if let Some(tok) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            attempts.push((tok, false));
            attempts.push((tok, true));
        }
        if attempts.is_empty() {
            return Ok(vec![]);
        }

        let lim = limit.clamp(1, 100);
        let persisted_body = json!({
            "operationName": "ChannelFollows",
            "variables": { "limit": lim, "order": "DESC" },
            "extensions": {
                "persistedQuery": {
                    "version": 1,
                    "sha256Hash": "eecf815273d3d949e5cf0085cc5084cd8a1b5b7b6f7990cf43cb0beadf546907"
                }
            }
        });
        let inline_body = json!({
            "query": "query UserFollowedUsers($first: Int) { user { follows(first: $first, order: ASC) { edges { node { id login displayName profileImageURL(width: 70) } } } } }",
            "variables": { "first": lim }
        });

        for (tok, use_android) in attempts {
            for (label, body) in [("ChannelFollows", &persisted_body), ("UserFollowedUsers", &inline_body)] {
                let Ok(data) = self.gql_post(body, use_android, Some(tok)).await else {
                    continue;
                };
                if let Some(edges) = data["data"]["user"]["follows"]["edges"].as_array() {
                    if !edges.is_empty() {
                        let mut out = Vec::new();
                        for e in edges {
                            let n = &e["node"];
                            if !n["stream"].is_null() {
                                continue;
                            }
                            let Some(login) = n["login"].as_str() else { continue };
                            out.push(OfflineFollowedChannel {
                                id: n["id"].as_str().unwrap_or("").to_string(),
                                login: login.to_string(),
                                display_name: n["displayName"].as_str().unwrap_or(login).to_string(),
                                avatar_url: n["profileImageURL"].as_str().unwrap_or("").to_string(),
                            });
                        }
                        xtra_core::diag::info(
                            "APP",
                            format!(
                                "[sidebar] Suivis chargés via {label}: {} hors ligne / {} total (android={})",
                                out.len(),
                                edges.len(),
                                use_android
                            ),
                        );
                        return Ok(out);
                    }
                }
            }
        }
        xtra_core::diag::info("APP", "[sidebar] Suivis hors ligne: 0 retournés par Twitch GQL");
        Ok(vec![])
    }

    /// Fetches Twitch's real personalized sidebar sections (`RECOMMENDED_SECTION` & `SIMILAR_SECTION`)
    /// using the exact authenticated `personalSections` GQL query!
    pub async fn fetch_personal_sidebar_sections(
        &self,
        context_channel: Option<&str>,
    ) -> Result<(Vec<StreamInfo>, Vec<StreamInfo>)> {
        let auth_pair = self
            .web_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|t| (t, false))
            .or_else(|| {
                self.code_token
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|t| (t, true))
            });
        let Some((tok, use_android)) = auth_pair else {
            return Ok((vec![], vec![]));
        };

        let mut sections = vec!["RECOMMENDED_SECTION"];
        let mut rec_ctx = serde_json::Map::new();
        rec_ctx.insert("platform".into(), json!("web"));
        let mut input = serde_json::Map::new();
        if let Some(ch) = context_channel.map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()) {
            sections.push("SIMILAR_SECTION");
            rec_ctx.insert("channelName".into(), json!(ch));
            input.insert("contextChannelName".into(), json!(ch));
        }
        input.insert("sectionInputs".into(), json!(sections));
        input.insert("recommendationContext".into(), Value::Object(rec_ctx));

        let query = r#"
            query PersonalSidebar($input: PersonalSectionInput!) {
                personalSections(input: $input) {
                    type
                    items {
                        ... on PersonalSectionChannel {
                            user {
                                id
                                login
                                displayName
                                profileImageURL(width: 150)
                                broadcastSettings { language title }
                                stream {
                                    id
                                    createdAt
                                    viewersCount
                                    previewImageURL(width: 440, height: 248)
                                    freeformTags { name }
                                    game { id displayName slug }
                                }
                            }
                        }
                    }
                }
            }
        "#;
        let body = json!({ "query": query, "variables": { "input": Value::Object(input) } });
        // Exact Android `getGQLRecommendationHeaders` parity: pass our single persistent `X-Device-Id`
        let data = self.gql_post_with_opts(&body, use_android, Some(tok), true).await?;

        let mut recommended = Vec::new();
        let mut similar = Vec::new();
        if let Some(secs) = data["data"]["personalSections"].as_array() {
            for sec in secs {
                let stype = sec["type"].as_str().unwrap_or("");
                let target = if stype == "SIMILAR_SECTION" {
                    &mut similar
                } else if stype == "RECOMMENDED_SECTION" || stype == "POPULAR_SECTION" {
                    &mut recommended
                } else {
                    continue;
                };
                if let Some(items) = sec["items"].as_array() {
                    for it in items {
                        let u = &it["user"];
                        let st = &u["stream"];
                        if st.is_null() {
                            continue;
                        }
                        let Some(login) = u["login"].as_str() else { continue };
                        target.push(StreamInfo {
                            stream_id: st["id"].as_str().unwrap_or("").to_string(),
                            channel_id: u["id"].as_str().unwrap_or("").to_string(),
                            channel_login: login.to_string(),
                            channel_name: u["displayName"].as_str().unwrap_or(login).to_string(),
                            title: u["broadcastSettings"]["title"].as_str().unwrap_or("").to_string(),
                            game_id: st["game"]["id"].as_str().map(String::from),
                            game_name: st["game"]["displayName"].as_str().unwrap_or("").to_string(),
                            viewer_count: st["viewersCount"].as_u64().unwrap_or(0),
                            started_at: st["createdAt"].as_str().map(String::from),
                            language: u["broadcastSettings"]["language"].as_str().unwrap_or("").to_string(),
                            thumbnail_url: st["previewImageURL"].as_str().unwrap_or("").to_string(),
                            avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
                            tags: parse_freeform_tags(st),
                            is_live: true,
                            costream_count: 0,
                            notifications_enabled: false,
                        });
                    }
                }
            }
        }
        xtra_core::diag::info(
            "APP",
            format!(
                "[sidebar] personalSections: rec={} · similar={} (ctx={:?})",
                recommended.len(),
                similar.len(),
                context_channel
            ),
        );
        Ok((recommended, similar))
    }

    /// Fetches "Les spectateurs de X regardent aussi": uses Twitch's real `personalSections(SIMILAR_SECTION)` first,
    /// with category/language fallback if logged out or empty!
    pub async fn fetch_similar_live_channels(
        &self,
        channel_login: &str,
        game_name: Option<&str>,
        languages: &[String],
        limit: usize,
    ) -> Result<Vec<StreamInfo>> {
        let low = channel_login.trim().to_lowercase();
        if let Ok((_, mut sim)) = self.fetch_personal_sidebar_sections(Some(&low)).await {
            sim.retain(|s| !s.channel_login.eq_ignore_ascii_case(&low) && s.is_live);
            if !sim.is_empty() {
                sim.truncate(limit);
                return Ok(sim);
            }
        }
        let mut list = if let Some(g) = game_name.filter(|s| !s.trim().is_empty()) {
            self.fetch_game_streams_sorted(g, languages, "RELEVANCE", limit + 4)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if list.len() < 3 {
            if let Ok(top) = self.fetch_top_streams_sorted(languages, "RELEVANCE", limit + 6).await {
                for s in top {
                    if !list.iter().any(|x| x.channel_login.eq_ignore_ascii_case(&s.channel_login)) {
                        list.push(s);
                    }
                }
            }
        }
        list.retain(|s| !s.channel_login.eq_ignore_ascii_case(&low) && s.is_live);
        list.truncate(limit);
        Ok(list)
    }

    /// Exact XtraPlus `loadBatchCoStreamInfo` parity:
    /// Queries Twitch Stream Together (`channel.collaboration.collaborators`),
    /// Shared Chat (`sharedChatSession`), official co-streams (`stream.costreamDetails`),
    /// and optionally `guestStarSessionCall`, then hydrates all live partner channels (avatars, viewers, game, title)!
    pub async fn fetch_batch_costream_info(
        &self,
        channel_ids: &[String],
        include_guest_star: bool,
    ) -> Result<std::collections::HashMap<String, CoStreamInfo>> {
        use std::collections::{HashMap, HashSet};

        let valid_ids: Vec<String> = channel_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if valid_ids.is_empty() {
            return Ok(HashMap::new());
        }

        let auth_pair = self
            .web_token
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|t| (Some(t), false))
            .or_else(|| {
                self.code_token
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|t| (Some(t), true))
            })
            .unwrap_or((None, false));

        let mut partner_ids_by_ch: HashMap<String, Vec<String>> = HashMap::new();
        let mut shared_ids_by_ch: HashMap<String, Vec<String>> = HashMap::new();
        let mut is_shared_by_ch: HashMap<String, bool> = HashMap::new();
        let mut streak_by_ch: HashMap<String, u32> = HashMap::new();
        let mut hype_by_ch: HashMap<String, (u32, bool, bool)> = HashMap::new();
        let _ = include_guest_star;

        // Fire small 4-channel micro-batches IN PARALLEL so Twitch GraphQL never hits query-complexity limits
        // on `guestStarSessionCall` / `sharedChatSession` / `hypeTrain` / `watchStreak` and completes in ~1 RTT!
        let mut chunk_set = tokio::task::JoinSet::new();
        for chunk in valid_ids.chunks(4) {
            let chunk_vec: Vec<String> = chunk.to_vec();
            let cli = self.clone();
            let tok_owned = auth_pair.0.map(String::from);
            let is_code = auth_pair.1;
            chunk_set.spawn(async move {
                let vars_decl: String = (0..chunk_vec.len())
                    .map(|i| format!("$id{i}: ID!"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut vars_map = serde_json::Map::new();
                for (i, id) in chunk_vec.iter().enumerate() {
                    vars_map.insert(format!("id{i}"), json!(id));
                }

                let collab_fields: String = (0..chunk_vec.len())
                    .map(|i| format!("c{i}: channel(id: $id{i}) {{ collaboration {{ collaborators {{ status user {{ id login }} }} }} }}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let gs_fields: String = (0..chunk_vec.len())
                    .map(|i| format!("g{i}: channel(id: $id{i}) {{ guestStarSessionCall {{ host {{ id }} guests {{ user {{ id }} }} }} }}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let shared_fields: String = (0..chunk_vec.len())
                    .map(|i| format!("s{i}: sharedChatSession(channelID: $id{i}) {{ status host {{ id }} participants {{ status channel {{ id }} }} }}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let hype_fields: String = (0..chunk_vec.len())
                    .map(|i| format!("h{i}: channel(id: $id{i}) {{ hypeTrain {{ level isGoldenKappaTrain isTreasureTrain }} }}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                let streak_fields: String = (0..chunk_vec.len())
                    .map(|i| format!("w{i}: channel(id: $id{i}) {{ self {{ communityPoints {{ watchStreak {{ streakCount }} }} }} }}"))
                    .collect::<Vec<_>>()
                    .join(" ");

                let collab_body = json!({
                    "query": format!("query CollaborationRoster({vars_decl}) {{ {collab_fields} }}"),
                    "variables": Value::Object(vars_map.clone()),
                });
                let gs_body = json!({
                    "query": format!("query GuestStarBatch({vars_decl}) {{ {gs_fields} }}"),
                    "variables": Value::Object(vars_map.clone()),
                });
                let shared_body = json!({
                    "query": format!("query SharedChatBatch({vars_decl}) {{ {shared_fields} }}"),
                    "variables": Value::Object(vars_map.clone()),
                });
                let hype_body = json!({
                    "query": format!("query HypeBatch({vars_decl}) {{ {hype_fields} }}"),
                    "variables": Value::Object(vars_map.clone()),
                });
                let streak_body = json!({
                    "query": format!("query StreakBatch({vars_decl}) {{ {streak_fields} }}"),
                    "variables": Value::Object(vars_map),
                });
                let costream_body = json!({
                    "query": "query($ids: [ID!]) { users(ids: $ids) { id stream { costreamDetails { costreamersCount topCostreamers { id login } } } } }",
                    "variables": { "ids": chunk_vec },
                });

                let tok = tok_owned.as_deref();
                let (collab_res, gs_res, shared_res, costream_res, hype_res, streak_res) = tokio::join!(
                    cli.gql_post(&collab_body, is_code, tok),
                    cli.gql_post(&gs_body, is_code, tok),
                    cli.gql_post(&shared_body, is_code, tok),
                    cli.gql_post(&costream_body, is_code, tok),
                    cli.gql_post(&hype_body, is_code, tok),
                    cli.gql_post(&streak_body, is_code, tok),
                );
                (chunk_vec, collab_res, gs_res, shared_res, costream_res, hype_res, streak_res)
            });
        }

        while let Some(joined) = chunk_set.join_next().await {
            let Ok((chunk, collab_res, gs_res, shared_res, costream_res, hype_res, streak_res)) = joined else {
                continue;
            };

            if let Ok(data) = collab_res {
                for (i, self_id) in chunk.iter().enumerate() {
                    if let Some(arr) = data["data"][format!("c{i}")]["collaboration"]["collaborators"].as_array() {
                        let entry = partner_ids_by_ch.entry(self_id.clone()).or_default();
                        for el in arr {
                            let st = el["status"].as_str().unwrap_or("");
                            if st.is_empty() || st.eq_ignore_ascii_case("ACTIVE") || st.eq_ignore_ascii_case("JOINED") {
                                if let Some(uid) = el["user"]["id"].as_str().filter(|s| !s.is_empty() && *s != self_id.as_str()) {
                                    if !entry.iter().any(|x| x == uid) {
                                        entry.push(uid.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Ok(data) = gs_res {
                for (i, self_id) in chunk.iter().enumerate() {
                    let call = &data["data"][format!("g{i}")]["guestStarSessionCall"];
                    if call.is_null() {
                        continue;
                    }
                    let entry = partner_ids_by_ch.entry(self_id.clone()).or_default();
                    if let Some(hid) = call["host"]["id"].as_str().filter(|s| !s.is_empty() && *s != self_id.as_str()) {
                        if !entry.iter().any(|x| x == hid) {
                            entry.push(hid.to_string());
                        }
                    }
                    if let Some(guests) = call["guests"].as_array() {
                        for g in guests {
                            if let Some(gid) = g["user"]["id"].as_str().filter(|s| !s.is_empty() && *s != self_id.as_str()) {
                                if !entry.iter().any(|x| x == gid) {
                                    entry.push(gid.to_string());
                                }
                            }
                        }
                    }
                }
            }

            if let Ok(data) = shared_res {
                for (i, self_id) in chunk.iter().enumerate() {
                    let sess = &data["data"][format!("s{i}")];
                    if sess.is_null() {
                        continue;
                    }
                    let st = sess["status"].as_str().unwrap_or("");
                    if !st.is_empty() && !st.eq_ignore_ascii_case("ACTIVE") && !st.eq_ignore_ascii_case("CREATED") {
                        continue;
                    }
                    let mut ids = Vec::new();
                    if let Some(hid) = sess["host"]["id"].as_str().filter(|s| !s.is_empty()) {
                        ids.push(hid.to_string());
                    }
                    if let Some(parts) = sess["participants"].as_array() {
                        for p in parts {
                            let pst = p["status"].as_str().unwrap_or("");
                            if pst.is_empty() || pst.eq_ignore_ascii_case("ACTIVE") || pst.eq_ignore_ascii_case("JOINED") {
                                if let Some(cid) = p["channel"]["id"].as_str().filter(|s| !s.is_empty()) {
                                    if !ids.iter().any(|x| x == cid) {
                                        ids.push(cid.to_string());
                                    }
                                }
                            }
                        }
                    }
                    if ids.len() >= 2 {
                        is_shared_by_ch.insert(self_id.clone(), true);
                        shared_ids_by_ch.insert(self_id.clone(), ids.clone());
                        let entry = partner_ids_by_ch.entry(self_id.clone()).or_default();
                        for pid in ids {
                            if pid != *self_id && !entry.iter().any(|x| x == &pid) {
                                entry.push(pid);
                            }
                        }
                    }
                }
            }

            if let Ok(data) = costream_res {
                if let Some(users) = data["data"]["users"].as_array() {
                    for u in users {
                        let Some(self_id) = u["id"].as_str() else { continue };
                        if let Some(arr) = u["stream"]["costreamDetails"]["topCostreamers"].as_array() {
                            let entry = partner_ids_by_ch.entry(self_id.to_string()).or_default();
                            for tc in arr {
                                if let Some(uid) = tc["id"].as_str().filter(|s| !s.is_empty() && *s != self_id) {
                                    if !entry.iter().any(|x| x == uid) {
                                        entry.push(uid.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Ok(data) = hype_res {
                for (i, self_id) in chunk.iter().enumerate() {
                    let ht = &data["data"][format!("h{i}")]["hypeTrain"];
                    if let Some(lvl) = ht["level"].as_u64().filter(|&l| l > 0) {
                        hype_by_ch.insert(
                            self_id.clone(),
                            (
                                lvl as u32,
                                ht["isTreasureTrain"].as_bool().unwrap_or(false),
                                ht["isGoldenKappaTrain"].as_bool().unwrap_or(false),
                            ),
                        );
                    }
                }
            }

            if let Ok(data) = streak_res {
                for (i, self_id) in chunk.iter().enumerate() {
                    if let Some(cnt) = data["data"][format!("w{i}")]["self"]["communityPoints"]["watchStreak"]["streakCount"].as_u64().filter(|&c| c > 0) {
                        streak_by_ch.insert(self_id.clone(), cnt as u32);
                    }
                }
            }
        }

        // Symmetrically propagate discovered co-stream partnerships across all queried channels
        // (if channel A reports partners [B, C], ensure B and C also know about A and each other!).
        let valid_set: HashSet<String> = valid_ids.iter().cloned().collect();
        let snapshot_partners: Vec<(String, Vec<String>)> = partner_ids_by_ch
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (a, peers) in snapshot_partners {
            if peers.is_empty() {
                continue;
            }
            let mut group = Vec::with_capacity(peers.len() + 1);
            group.push(a.clone());
            for p in peers {
                if !group.iter().any(|x| x == &p) {
                    group.push(p);
                }
            }
            let shared_flag = is_shared_by_ch.get(&a).copied().unwrap_or(false);
            let shared_list = shared_ids_by_ch.get(&a).cloned();
            for member in &group {
                if !valid_set.contains(member) {
                    continue;
                }
                let entry = partner_ids_by_ch.entry(member.clone()).or_default();
                for other in &group {
                    if other != member && !entry.iter().any(|x| x == other) {
                        entry.push(other.clone());
                    }
                }
                if shared_flag {
                    is_shared_by_ch.insert(member.clone(), true);
                    if let Some(ref sl) = shared_list {
                        shared_ids_by_ch.entry(member.clone()).or_insert_with(|| sl.clone());
                    }
                }
            }
        }

        // Hydrate all discovered partner IDs in batched `users(ids:)` calls so we have exact avatars, viewers, titles!
        let all_partner_ids: Vec<String> = partner_ids_by_ch
            .values()
            .flat_map(|v| v.iter().cloned())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        let mut hydrated: HashMap<String, CoStreamPartner> = HashMap::new();
        for chunk in all_partner_ids.chunks(40) {
            let body = json!({
                "query": r#"
                    query HydratePartners($ids: [ID!]) {
                        users(ids: $ids) {
                            id
                            login
                            displayName
                            profileImageURL(width: 150)
                            broadcastSettings { title }
                            stream {
                                id
                                viewersCount
                                previewImageURL(width: 440, height: 248)
                                game { displayName }
                            }
                        }
                    }
                "#,
                "variables": { "ids": chunk },
            });
            if let Ok(data) = self.gql_post(&body, auth_pair.1, auth_pair.0).await {
                if let Some(users) = data["data"]["users"].as_array() {
                    for u in users {
                        let Some(id) = u["id"].as_str().filter(|s| !s.is_empty()) else { continue };
                        let Some(login) = u["login"].as_str().filter(|s| !s.is_empty()) else { continue };
                        let stream = &u["stream"];
                        let is_live = !stream.is_null() && stream["id"].as_str().is_some();
                        hydrated.insert(
                            id.to_string(),
                            CoStreamPartner {
                                id: id.to_string(),
                                login: login.to_lowercase(),
                                display_name: u["displayName"].as_str().unwrap_or(login).to_string(),
                                avatar_url: u["profileImageURL"].as_str().unwrap_or("").to_string(),
                                viewer_count: stream["viewersCount"].as_u64().unwrap_or(0),
                                is_live,
                                game_name: stream["game"]["displayName"].as_str().unwrap_or("").to_string(),
                                title: u["broadcastSettings"]["title"].as_str().unwrap_or("").to_string(),
                                thumbnail_url: stream["previewImageURL"].as_str().unwrap_or("").to_string(),
                            },
                        );
                    }
                }
            }
        }

        let mut out: HashMap<String, CoStreamInfo> = HashMap::new();
        for self_id in &valid_ids {
            let pids = partner_ids_by_ch.remove(self_id).unwrap_or_default();
            let mut partners: Vec<CoStreamPartner> = pids
                .into_iter()
                .filter_map(|pid| hydrated.get(&pid).cloned())
                .filter(|p| p.is_live)
                .collect();
            partners.sort_by(|a, b| b.viewer_count.cmp(&a.viewer_count));
            let is_shared = is_shared_by_ch.get(self_id).copied().unwrap_or(false);
            let streak = streak_by_ch.get(self_id).copied().unwrap_or(0);
            let hype = hype_by_ch.get(self_id).copied();
            if !partners.is_empty() || is_shared || streak > 0 || hype.is_some() {
                let partners_viewers: u64 = partners.iter().map(|p| p.viewer_count).sum();
                out.insert(
                    self_id.clone(),
                    CoStreamInfo {
                        partners,
                        is_shared_chat: is_shared,
                        shared_chat_channel_ids: shared_ids_by_ch.remove(self_id).unwrap_or_default(),
                        partners_viewers,
                        watch_streak_count: streak,
                        hype_train_level: hype.map(|(l, _, _)| l),
                        hype_train_is_treasure: hype.map(|(_, tr, _)| tr).unwrap_or(false),
                        hype_train_is_golden: hype.map(|(_, _, g)| g).unwrap_or(false),
                    },
                );
            }
        }

        Ok(out)
    }

    /// Real Twitch "Recommended for you" loader (exact XtraPlus `TvRecommendedStreams` + `personalSections` parity):
    /// Combines authenticated `RECOMMENDED_SECTION` + `SIMILAR_SECTION` seeded from user's most-watched/favorite/followed channels!
    pub async fn fetch_recommended_for_you(
        &self,
        seed_logins: &[String],
        exclude_logins: &[String],
        languages: &[String],
        limit: usize,
    ) -> Result<Vec<StreamInfo>> {
        use std::collections::HashSet;
        let mut excluded: HashSet<String> = exclude_logins
            .iter()
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<StreamInfo> = Vec::new();

        // 1) Twitch's real account `RECOMMENDED_SECTION`
        if let Ok((rec, _)) = self.fetch_personal_sidebar_sections(None).await {
            for s in rec {
                let low = s.channel_login.to_lowercase();
                if s.is_live && !excluded.contains(&low) && seen.insert(low) {
                    out.push(s);
                }
            }
        }

        // 2) Sequential `SIMILAR_SECTION` across at most 2 seeds ONLY when we still need more streams
        //    (avoids bursty 5-way GQL storms at startup!)
        if out.len() < limit {
            let seeds: Vec<String> = seed_logins
                .iter()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .take(2)
                .collect();
            for seed in seeds {
                if out.len() >= limit {
                    break;
                }
                if let Ok((_, sim)) = self.fetch_personal_sidebar_sections(Some(&seed)).await {
                    for s in sim {
                        let low = s.channel_login.to_lowercase();
                        if s.is_live && !excluded.contains(&low) && seen.insert(low) {
                            out.push(s);
                        }
                    }
                }
            }
        }

        // 3) Fallback only if completely logged out / zero suggestions returned
        if out.len() < 4 {
            if let Ok(top) = self.fetch_top_streams_sorted(languages, "RELEVANCE", limit + 8).await {
                for s in top {
                    let low = s.channel_login.to_lowercase();
                    if s.is_live && !excluded.contains(&low) && seen.insert(low) {
                        out.push(s);
                    }
                }
            }
        }
        excluded.clear();
        out.truncate(limit);
        Ok(out)
    }

    /// Fetches recent VODs across followed channels in parallel (sorted newest first).
    pub async fn fetch_followed_recent_vods(
        &self,
        logins: &[String],
        limit: usize,
        broadcast_type: Option<&str>,
    ) -> Result<Vec<VideoInfo>> {
        let btype = match broadcast_type.unwrap_or("ARCHIVE").to_uppercase().as_str() {
            "HIGHLIGHT" => "HIGHLIGHT",
            "UPLOAD" => "UPLOAD",
            _ => "ARCHIVE",
        }
        .to_string();
        let max_channels = if limit > 16 { 16 } else { 8 };
        let per_channel = if limit > 16 { 4 } else { 3 };
        let mut set = tokio::task::JoinSet::new();
        for l in logins.iter().take(max_channels).cloned() {
            let cli = self.clone();
            let bt = btype.clone();
            set.spawn(async move { cli.fetch_channel_videos_page(&l, &bt, "TIME", per_channel, None).await });
        }
        let mut all: Vec<VideoInfo> = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(Ok(page)) = joined {
                all.extend(page.videos);
            }
        }
        all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        all.truncate(limit);
        Ok(all)
    }

    /// Fetches top recent clips across followed channels in parallel (sorted by views).
    pub async fn fetch_followed_top_clips(
        &self,
        logins: &[String],
        limit: usize,
        period: Option<&str>,
    ) -> Result<Vec<ClipInfo>> {
        let p = match period.unwrap_or("LAST_WEEK").to_uppercase().as_str() {
            "LAST_DAY" => "LAST_DAY",
            "LAST_MONTH" => "LAST_MONTH",
            "ALL_TIME" => "ALL_TIME",
            _ => "LAST_WEEK",
        }
        .to_string();
        let max_channels = if limit > 16 { 14 } else { 8 };
        let per_channel = if limit > 16 { 4 } else { 3 };
        let mut set = tokio::task::JoinSet::new();
        for l in logins.iter().take(max_channels).cloned() {
            let cli = self.clone();
            let pf = p.clone();
            set.spawn(async move { cli.fetch_channel_clips_page(&l, &pf, per_channel, None).await });
        }
        let mut all: Vec<ClipInfo> = Vec::new();
        while let Some(joined) = set.join_next().await {
            if let Ok(Ok(page)) = joined {
                all.extend(page.clips);
            }
        }
        all.sort_by(|a, b| b.view_count.cmp(&a.view_count));
        all.truncate(limit);
        Ok(all)
    }

    /// Fetches official Twitch VOD chapter markers (`GAME_CHANGE` moments, exact Android `VideoMoments.graphql` parity).
    pub async fn fetch_vod_chapters(&self, video_id: &str) -> Result<Vec<VodChapter>> {
        let vid = video_id.trim().trim_start_matches('v');
        if vid.is_empty() {
            return Ok(Vec::new());
        }
        let query = r#"
            query VideoMoments($id: ID, $first: Int, $after: Cursor) {
                video(id: $id) {
                    moments(first: $first, after: $after, sort: ASC, types: [GAME_CHANGE], momentRequestType: VIDEO_CHAPTER_MARKERS) {
                        edges {
                            cursor
                            node {
                                description
                                details {
                                    ... on GameChangeMomentDetails {
                                        game {
                                            boxArtURL
                                            displayName
                                            id
                                        }
                                    }
                                }
                                durationMilliseconds
                                positionMilliseconds
                            }
                        }
                        pageInfo {
                            hasNextPage
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "id": vid, "first": 100, "after": Value::Null }
        });
        let data = self.gql_post(&body, true, None).await?;
        let mut chapters = Vec::new();
        if let Some(edges) = data["data"]["video"]["moments"]["edges"].as_array() {
            for edge in edges {
                let node = &edge["node"];
                let pos_ms = node["positionMilliseconds"].as_u64().unwrap_or(0);
                let dur_ms = node["durationMilliseconds"].as_u64().unwrap_or(0);
                let game = &node["details"]["game"];
                let game_id = game["id"].as_str().unwrap_or("").to_string();
                let raw_name = game["displayName"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| node["description"].as_str().filter(|s| !s.trim().is_empty()))
                    .unwrap_or("Chapter")
                    .trim()
                    .to_string();
                let box_art_url = game["boxArtURL"]
                    .as_str()
                    .unwrap_or("")
                    .replace("{width}", "72")
                    .replace("{height}", "96");
                chapters.push(VodChapter {
                    position_secs: pos_ms / 1000,
                    duration_secs: dur_ms / 1000,
                    game_id,
                    game_name: raw_name,
                    box_art_url,
                });
            }
        }
        chapters.sort_by_key(|c| c.position_secs);
        Ok(chapters)
    }

    /// Fetches the active chat viewer list grouped by role (exact Android `UserChatters.graphql` parity).
    pub async fn fetch_channel_chatters(
        &self,
        login: &str,
        channel_id: Option<&str>,
    ) -> Result<ChannelChattersInfo> {
        let clean_login = login.trim().to_lowercase();
        let clean_id = channel_id.map(|s| s.trim()).filter(|s| !s.is_empty());
        if clean_login.is_empty() && clean_id.is_none() {
            return Ok(ChannelChattersInfo::default());
        }
        let query = r#"
            query UserChatters($id: ID, $login: String) {
                user(id: $id, login: $login, lookupType: ALL) {
                    channel {
                        chatters {
                            broadcasters { login }
                            count
                            moderators { login }
                            vips { login }
                            viewers { login }
                        }
                    }
                }
            }
        "#;
        let vars = if let Some(cid) = clean_id {
            json!({ "id": cid, "login": Value::Null })
        } else {
            json!({ "id": Value::Null, "login": clean_login })
        };
        let body = json!({ "query": query, "variables": vars });
        let (use_android, tok) = if let Some(t) = self.code_token.as_deref().filter(|s| !s.is_empty()) {
            (true, Some(t))
        } else if let Some(t) = self.web_token.as_deref().filter(|s| !s.is_empty()) {
            (false, Some(t))
        } else {
            (true, None)
        };
        let data = self.gql_post(&body, use_android, tok).await?;
        let ch = &data["data"]["user"]["channel"]["chatters"];
        let parse_group = |key: &str| -> Vec<String> {
            let mut list: Vec<String> = ch[key]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x["login"].as_str().map(|s| s.trim().to_string()))
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            list.sort_by_key(|s| s.to_lowercase());
            list.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            list
        };
        let broadcasters = parse_group("broadcasters");
        let moderators = parse_group("moderators");
        let vips = parse_group("vips");
        let viewers = parse_group("viewers");
        let fallback_total =
            (broadcasters.len() + moderators.len() + vips.len() + viewers.len()) as u64;
        let count = ch["count"].as_u64().unwrap_or(fallback_total);
        Ok(ChannelChattersInfo {
            count,
            broadcasters,
            moderators,
            vips,
            viewers,
        })
    }

    fn auth_candidates(&self) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        if let Some(c) = self.code_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push((c.to_string(), true));
        }
        if let Some(w) = self.web_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push((w.to_string(), false));
        }
        out
    }

    /// Fetches Twitch Chat Identity (owned global badges, selected global/channel badge,
    /// channel subscription status, display preview badges, and current chat color).
    pub async fn fetch_chat_identity(
        &self,
        channel_login: &str,
        channel_id: Option<&str>,
    ) -> Result<ChatIdentityInfo> {
        let candidates = self.auth_candidates();
        if candidates.is_empty() {
            return Err(anyhow!("Sign in required to customize Chat Identity"));
        }
        let clean_login = channel_login.trim().to_lowercase();
        let mut resolved_channel_id = channel_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("")
            .to_string();
        if resolved_channel_id.is_empty() && !clean_login.is_empty() {
            if let Ok((cid, _, _)) = self.fetch_user_profile(&clean_login).await {
                resolved_channel_id = cid;
            }
        }
        let has_channel = !clean_login.is_empty();
        let has_channel_id = !resolved_channel_id.is_empty();

        let query = r#"
query XtraChatIdentity($login: String!, $hasChannel: Boolean!, $channelID: ID!, $hasChannelID: Boolean!) {
  currentUser {
    id
    login
    displayName
    chatColor
    hasPrime
    hasTurbo
    availableBadges { id setID version title description imageURL(size: DOUBLE) }
    selectedBadge { id setID version title description imageURL(size: DOUBLE) }
    displayBadges(channelID: $channelID) @include(if: $hasChannelID) {
      id setID version title description imageURL(size: DOUBLE)
    }
  }
  channel: user(login: $login) @include(if: $hasChannel) {
    id
    login
    displayName
    self {
      subscriptionBenefit { id tier }
      availableBadges { id setID version title description imageURL(size: DOUBLE) }
      selectedBadge { id setID version title description imageURL(size: DOUBLE) }
    }
  }
}
"#;
        let body = json!({
            "query": query,
            "variables": {
                "login": clean_login,
                "hasChannel": has_channel,
                "channelID": resolved_channel_id,
                "hasChannelID": has_channel_id,
            }
        });

        let mut last_err = String::new();
        for (tok, use_android) in candidates {
            match self.gql_post(&body, use_android, Some(&tok)).await {
                Ok(data) => {
                    let cu = &data["data"]["currentUser"];
                    if cu.is_null() {
                        if let Some(msg) = data["errors"][0]["message"].as_str() {
                            last_err = msg.to_string();
                        }
                        continue;
                    }
                    let ch = &data["data"]["channel"];
                    let ch_self = &ch["self"];
                    let final_ch_id = ch["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| resolved_channel_id.clone());
                    return Ok(ChatIdentityInfo {
                        user_id: cu["id"].as_str().unwrap_or("").to_string(),
                        login: cu["login"].as_str().unwrap_or("").to_string(),
                        display_name: cu["displayName"]
                            .as_str()
                            .or_else(|| cu["login"].as_str())
                            .unwrap_or("")
                            .to_string(),
                        chat_color: cu["chatColor"].as_str().unwrap_or("").to_string(),
                        has_prime: cu["hasPrime"].as_bool().unwrap_or(false),
                        has_turbo: cu["hasTurbo"].as_bool().unwrap_or(false),
                        channel_id: final_ch_id,
                        channel_login: ch["login"]
                            .as_str()
                            .unwrap_or(&clean_login)
                            .to_string(),
                        channel_display_name: ch["displayName"]
                            .as_str()
                            .or_else(|| ch["login"].as_str())
                            .unwrap_or(&clean_login)
                            .to_string(),
                        is_subscribed: !ch_self["subscriptionBenefit"].is_null(),
                        available_global_badges: parse_chat_identity_badges(&cu["availableBadges"]),
                        selected_global_badge: parse_chat_identity_badge(&cu["selectedBadge"]),
                        available_channel_badges: parse_chat_identity_badges(&ch_self["availableBadges"]),
                        selected_channel_badge: parse_chat_identity_badge(&ch_self["selectedBadge"]),
                        display_badges: parse_chat_identity_badges(&cu["displayBadges"]),
                    });
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(anyhow!(if last_err.is_empty() {
            "Failed to load Chat Identity".to_string()
        } else {
            last_err
        }))
    }

    /// Updates the user's global Twitch chat username color (official Helix `PUT /helix/chat/color`
    /// with GQL `updateChatColor` fallback).
    pub async fn update_chat_color(&self, user_id: &str, raw_color: &str) -> Result<String> {
        let candidates = self.auth_candidates();
        if candidates.is_empty() {
            return Err(anyhow!("Sign in required to change chat color"));
        }
        let (hex_color, helix_param) = normalize_twitch_chat_color(raw_color)
            .ok_or_else(|| anyhow!("Invalid chat color (expected #RRGGBB or Twitch preset)"))?;

        let mut last_err = String::new();

        // 1. Official Helix PUT /helix/chat/color
        if !user_id.trim().is_empty() {
            let encoded_color = if let Some(h) = helix_param.strip_prefix('#') {
                format!("%23{h}")
            } else {
                helix_param.clone()
            };
            let url = format!(
                "https://api.twitch.tv/helix/chat/color?user_id={}&color={encoded_color}",
                user_id.trim()
            );
            for (tok, use_android) in &candidates {
                let cid = if *use_android {
                    &self.android_client_id
                } else {
                    &self.web_client_id
                };
                if let Ok(resp) = self
                    .http
                    .put(&url)
                    .header("Client-Id", cid)
                    .header("Authorization", format!("Bearer {tok}"))
                    .send()
                    .await
                {
                    let status = resp.status();
                    if status.is_success() {
                        return Ok(hex_color);
                    }
                    let txt = resp.text().await.unwrap_or_default();
                    let msg = serde_json::from_str::<Value>(&txt)
                        .ok()
                        .and_then(|v| v["message"].as_str().map(String::from))
                        .unwrap_or(txt);
                    if !msg.trim().is_empty() {
                        let low = msg.to_ascii_lowercase();
                        if low.contains("turbo") || low.contains("prime") {
                            return Err(anyhow!("Prime or Turbo required for custom hex colors"));
                        }
                        last_err = msg;
                    }
                }
            }
        }

        // 2. Fallback: GQL updateChatColor
        let body = json!({
            "query": "mutation XtraUpdateChatColor($input: UpdateChatColorInput!) { updateChatColor(input: $input) { user { id chatColor } } }",
            "variables": { "input": { "color": hex_color } }
        });
        for (tok, use_android) in candidates {
            match self.gql_post(&body, use_android, Some(&tok)).await {
                Ok(data) => {
                    if let Some(err_msg) = data["errors"][0]["message"].as_str() {
                        last_err = format_points_error_code(err_msg);
                        continue;
                    }
                    if let Some(saved) = data["data"]["updateChatColor"]["user"]["chatColor"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                    {
                        return Ok(saved.to_string());
                    }
                    return Ok(hex_color);
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(anyhow!(if last_err.is_empty() {
            "Failed to update chat color".to_string()
        } else {
            last_err
        }))
    }

    /// Equips or clears the user's global Twitch chat badge (`set_id == ""` clears it).
    pub async fn select_global_badge(&self, set_id: &str, version: &str) -> Result<()> {
        let candidates = self.auth_candidates();
        if candidates.is_empty() {
            return Err(anyhow!("Sign in required to change chat badge"));
        }
        let sid = set_id.trim();
        let ver = version.trim();
        let body = if sid.is_empty() {
            json!({
                "query": "mutation XtraDeselectGlobalBadge { deselectGlobalBadge { user { id } } }"
            })
        } else {
            json!({
                "query": "mutation XtraSelectGlobalBadge($input: SelectGlobalBadgeInput!) { selectGlobalBadge(input: $input) { user { id selectedBadge { id setID version } } } }",
                "variables": {
                    "input": {
                        "badgeSetID": sid,
                        "badgeSetVersion": ver,
                    }
                }
            })
        };
        let mut last_err = String::new();
        for (tok, use_android) in candidates {
            match self.gql_post(&body, use_android, Some(&tok)).await {
                Ok(data) => {
                    if let Some(err_msg) = data["errors"][0]["message"].as_str() {
                        last_err = format_points_error_code(err_msg);
                        continue;
                    }
                    return Ok(());
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(anyhow!(if last_err.is_empty() {
            "Failed to update global badge".to_string()
        } else {
            last_err
        }))
    }

    /// Equips or clears a channel-specific Twitch chat badge override (`set_id == ""` resets to global badge).
    pub async fn select_channel_badge(
        &self,
        channel_id: &str,
        set_id: &str,
        version: &str,
    ) -> Result<()> {
        let candidates = self.auth_candidates();
        if candidates.is_empty() {
            return Err(anyhow!("Sign in required to change channel badge"));
        }
        let cid = channel_id.trim();
        if cid.is_empty() {
            return Err(anyhow!("Missing channel ID"));
        }
        let sid = set_id.trim();
        let ver = version.trim();
        let body = if sid.is_empty() {
            json!({
                "query": "mutation XtraDeselectChannelBadge($input: DeselectChannelBadgeInput!) { deselectChannelBadge(input: $input) { user { id } } }",
                "variables": { "input": { "channelID": cid } }
            })
        } else {
            json!({
                "query": "mutation XtraSelectChannelBadge($input: SelectChannelBadgeInput!) { selectChannelBadge(input: $input) { user { id } } }",
                "variables": {
                    "input": {
                        "channelID": cid,
                        "badgeSetID": sid,
                        "badgeSetVersion": ver,
                    }
                }
            })
        };
        let mut last_err = String::new();
        for (tok, use_android) in candidates {
            match self.gql_post(&body, use_android, Some(&tok)).await {
                Ok(data) => {
                    if let Some(err_msg) = data["errors"][0]["message"].as_str() {
                        last_err = format_points_error_code(err_msg);
                        continue;
                    }
                    return Ok(());
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        Err(anyhow!(if last_err.is_empty() {
            "Failed to update channel badge".to_string()
        } else {
            last_err
        }))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatIdentityBadge {
    pub id: String,
    pub set_id: String,
    pub version: String,
    pub title: String,
    pub description: String,
    pub image_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatIdentityInfo {
    pub user_id: String,
    pub login: String,
    pub display_name: String,
    pub chat_color: String,
    pub has_prime: bool,
    pub has_turbo: bool,
    pub channel_id: String,
    pub channel_login: String,
    pub channel_display_name: String,
    pub is_subscribed: bool,
    pub available_global_badges: Vec<ChatIdentityBadge>,
    pub selected_global_badge: Option<ChatIdentityBadge>,
    pub available_channel_badges: Vec<ChatIdentityBadge>,
    pub selected_channel_badge: Option<ChatIdentityBadge>,
    pub display_badges: Vec<ChatIdentityBadge>,
}

fn parse_chat_identity_badge(v: &Value) -> Option<ChatIdentityBadge> {
    if v.is_null() {
        return None;
    }
    let set_id = v["setID"].as_str()?.trim().to_string();
    let version = v["version"].as_str().unwrap_or("").trim().to_string();
    let image_url = v["imageURL"].as_str().unwrap_or("").trim().to_string();
    if set_id.is_empty() || !image_url.starts_with("https://") {
        return None;
    }
    Some(ChatIdentityBadge {
        id: v["id"].as_str().unwrap_or("").to_string(),
        set_id,
        version,
        title: v["title"].as_str().unwrap_or("").to_string(),
        description: v["description"].as_str().unwrap_or("").to_string(),
        image_url,
    })
}

fn parse_chat_identity_badges(arr: &Value) -> Vec<ChatIdentityBadge> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(items) = arr.as_array() {
        for item in items {
            if let Some(b) = parse_chat_identity_badge(item) {
                if seen.insert((b.set_id.clone(), b.version.clone())) {
                    out.push(b);
                }
            }
        }
    }
    out
}

fn normalize_twitch_chat_color(raw: &str) -> Option<(String, String)> {
    const PRESETS: &[(&str, &str)] = &[
        ("#FF0000", "red"),
        ("#0000FF", "blue"),
        ("#008000", "green"),
        ("#B22222", "firebrick"),
        ("#FF7F50", "coral"),
        ("#9ACD32", "yellow_green"),
        ("#FF4500", "orange_red"),
        ("#2E8B57", "sea_green"),
        ("#DAA520", "golden_rod"),
        ("#D2691E", "chocolate"),
        ("#5F9EA0", "cadet_blue"),
        ("#1E90FF", "dodger_blue"),
        ("#FF69B4", "hot_pink"),
        ("#8A2BE2", "blue_violet"),
        ("#00FF7F", "spring_green"),
    ];
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    for &(hex, name) in PRESETS {
        if lower == name || lower == name.replace('_', "") {
            return Some((hex.to_string(), name.to_string()));
        }
    }
    let hex_body = s.strip_prefix('#').unwrap_or(s);
    if hex_body.len() == 6 && hex_body.chars().all(|c| c.is_ascii_hexdigit()) {
        let up = format!("#{}", hex_body.to_ascii_uppercase());
        if let Some(&(_, name)) = PRESETS.iter().find(|&&(h, _)| h == up) {
            return Some((up, name.to_string()));
        }
        return Some((up.clone(), up));
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VodChapter {
    pub position_secs: u64,
    pub duration_secs: u64,
    pub game_id: String,
    pub game_name: String,
    pub box_art_url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelChattersInfo {
    pub count: u64,
    pub broadcasters: Vec<String>,
    pub moderators: Vec<String>,
    pub vips: Vec<String>,
    pub viewers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoStreamPartner {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
    pub viewer_count: u64,
    pub is_live: bool,
    pub game_name: String,
    pub title: String,
    pub thumbnail_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CoStreamInfo {
    pub partners: Vec<CoStreamPartner>,
    pub is_shared_chat: bool,
    pub shared_chat_channel_ids: Vec<String>,
    pub partners_viewers: u64,
    #[serde(default)]
    pub watch_streak_count: u32,
    #[serde(default)]
    pub hype_train_level: Option<u32>,
    #[serde(default)]
    pub hype_train_is_treasure: bool,
    #[serde(default)]
    pub hype_train_is_golden: bool,
}

fn base64_encode_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((input.len() + 2) / 3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((triple >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(triple & 0x3F) as usize] as char } else { '=' });
    }
    out
}

fn new_twitch_tx_id() -> String {
    let a: u32 = rand::random();
    let b: u16 = rand::random();
    let c: u16 = (rand::random::<u16>() & 0x0fff) | 0x4000;
    let d: u16 = (rand::random::<u16>() & 0x3fff) | 0x8000;
    let e: u64 = rand::random::<u64>() & 0x0000_ffff_ffff_ffff;
    format!("{a:08x}-{b:04x}-{c:04x}-{d:04x}-{e:012x}")
}

fn format_points_error_code(code: &str) -> String {
    match code.trim() {
        "NOT_ENOUGH_BALANCE" | "INSUFFICIENT_BALANCE" => "Insufficient Channel Points balance".to_string(),
        "INVALID_COST" => "Reward cost changed on the channel, please try again".to_string(),
        "REWARD_NOT_IN_STOCK" | "OUT_OF_STOCK" | "MAX_PER_STREAM_REACHED" => {
            "Reward is out of stock for this stream".to_string()
        }
        "MAX_PER_USER_PER_STREAM_REACHED" => {
            "Per-user redemption limit reached for this stream".to_string()
        }
        "REWARD_PAUSED" => "This reward is currently paused".to_string(),
        "REWARD_DISABLED" | "NOT_FOUND" => "This reward is no longer available".to_string(),
        "COOLDOWN_ACTIVE" | "GLOBAL_COOLDOWN_ACTIVE" => {
            "Cooldown active, please try again later".to_string()
        }
        "USER_NOT_SUBSCRIBED" => "Subscribers only on this channel".to_string(),
        "SUB_ONLY_MODE_NOT_ENABLED" | "NOT_IN_SUB_ONLY_MODE" | "SUBSCRIBER_ONLY_MODE_NOT_ACTIVE" => {
            "Chat is not currently in Subscriber-Only mode".to_string()
        }
        "USER_ALREADY_SUBSCRIBED" | "ALREADY_SUBSCRIBED" => {
            "You are already subscribed (no need to unlock)".to_string()
        }
        "EMOTE_ALREADY_UNLOCKED" | "ALREADY_UNLOCKED" => {
            "This emote is already unlocked".to_string()
        }
        "NO_EMOTES_AVAILABLE" | "NO_UNLOCKABLE_EMOTES" => {
            "No unlockable emotes available on this channel".to_string()
        }
        "CHAT_MESSAGE_REJECTED" | "AUTOMOD_REJECTED" => {
            "Message rejected by chat moderation".to_string()
        }
        "USER_BANNED" | "USER_TIMED_OUT" => "Unable to redeem: account restricted in this chat".to_string(),
        msg if msg.contains("integrity") || msg.contains("Integrity") => {
            "Rejected by Twitch integrity check (reconnect TV Code in Settings -> Accounts)".to_string()
        }
        other => format!("Redemption rejected: {other}"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPointReward {
    pub id: String,
    #[serde(default)]
    pub reward_type: Option<String>,
    pub title: String,
    pub prompt: String,
    pub cost: i64,
    pub is_paused: bool,
    pub is_in_stock: bool,
    pub is_user_input_required: bool,
    pub is_sub_only: bool,
    #[serde(default)]
    pub is_automatic: bool,
    pub background_color: String,
    pub cooldown_expires_at: Option<String>,
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPointEmoteMod {
    pub id: String,
    pub token: String,
    pub modifier_id: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPointEmoteVariant {
    pub id: String,
    pub token: String,
    pub url: String,
    pub is_unlockable: bool,
    #[serde(default)]
    pub modifications: Vec<ChannelPointEmoteMod>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPointsStore {
    pub channel_id: String,
    pub points_name: String,
    pub points_icon_url: Option<String>,
    pub balance: Option<i64>,
    pub available_claim_id: Option<String>,
    pub bits_balance: i64,
    #[serde(default)]
    pub watch_streak_count: u32,
    pub rewards: Vec<ChannelPointReward>,
    #[serde(default)]
    pub emote_variants: Vec<ChannelPointEmoteVariant>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutomaticRewardRedeemResult {
    pub reward_type: String,
    #[serde(default)]
    pub unlocked_emote_id: Option<String>,
    #[serde(default)]
    pub unlocked_emote_token: Option<String>,
    #[serde(default)]
    pub unlocked_emote_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinnedChatEmote {
    pub id: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinnedChatItem {
    pub id: String,
    pub sender: String,
    #[serde(default)]
    pub sender_color: Option<String>,
    pub pinned_by: String,
    pub text: String,
    #[serde(default)]
    pub twitch_emotes: Vec<PinnedChatEmote>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PollChoiceInfo {
    pub id: String,
    pub title: String,
    pub votes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivePollInfo {
    pub id: String,
    pub title: String,
    pub total_votes: u64,
    pub remaining_secs: Option<u64>,
    #[serde(default)]
    pub ends_at_ms: Option<i64>,
    pub points_cost: i64,
    pub choices: Vec<PollChoiceInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredictionOutcomeInfo {
    pub id: String,
    pub title: String,
    pub color: String,
    pub total_points: u64,
    pub total_users: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivePredictionInfo {
    pub id: String,
    pub title: String,
    pub status: String,
    pub outcomes: Vec<PredictionOutcomeInfo>,
    pub self_bet_outcome_id: Option<String>,
    pub self_bet_points: u64,
    #[serde(default)]
    pub ends_at_ms: Option<i64>,
    #[serde(default)]
    pub winning_outcome_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveHypeTrainInfo {
    pub id: String,
    pub level: u32,
    pub progress: u64,
    pub goal: u64,
    pub expires_at: Option<String>,
    #[serde(default)]
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub remaining_secs: u64,
    pub is_golden: bool,
    pub is_treasure: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveLiveEvents {
    pub poll: Option<ActivePollInfo>,
    pub prediction: Option<ActivePredictionInfo>,
    #[serde(default)]
    pub hype_train: Option<ActiveHypeTrainInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveDropInfo {
    pub id: String,
    pub drop_instance_id: Option<String>,
    pub campaign_name: String,
    pub game_name: String,
    pub title: String,
    pub current_minutes: u64,
    pub required_minutes: u64,
    pub is_active_here: bool,
    pub is_claimed: bool,
    pub is_account_connected: bool,
    pub account_link_url: Option<String>,
    pub end_at: Option<String>,
    pub image_url: Option<String>,
    #[serde(default)]
    pub drop_kind: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub details_url: Option<String>,
    #[serde(default)]
    pub repeat_current: u32,
    #[serde(default)]
    pub repeat_total: u32,
    #[serde(default)]
    pub day_complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewerBadgeInfo {
    pub title: String,
    pub image_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewerCardInfo {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
    pub banner_url: String,
    pub description: String,
    pub created_at: Option<String>,
    pub followed_channel_at: Option<String>,
    pub self_follows_user: bool,
    pub badges: Vec<ViewerBadgeInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhisperThreadInfo {
    pub id: String,
    pub peer_id: String,
    pub peer_login: String,
    pub peer_name: String,
    pub peer_avatar: String,
    pub unread_count: u32,
    pub last_message: String,
    #[serde(default)]
    pub last_message_id: String,
    #[serde(default)]
    pub last_message_from_me: bool,
    pub last_updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfflineFollowedChannel {
    pub id: String,
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhisperMessageInfo {
    pub id: String,
    pub from_id: String,
    pub from_login: String,
    pub from_name: String,
    pub body: String,
    pub sent_at: String,
}

fn parse_freeform_tags(stream_val: &Value) -> Vec<String> {
    stream_val["freeformTags"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_stream_edges(edges_val: &Value) -> Vec<StreamInfo> {
    let mut out = Vec::new();
    let Some(edges) = edges_val.as_array() else {
        return out;
    };
    for e in edges {
        let n = &e["node"];
        let b = &n["broadcaster"];
        let Some(login) = b["login"].as_str() else {
            continue;
        };
        let tags = parse_freeform_tags(n);
        out.push(StreamInfo {
            stream_id: n["id"].as_str().unwrap_or("").to_string(),
            channel_id: b["id"].as_str().unwrap_or("").to_string(),
            channel_login: login.to_string(),
            channel_name: b["displayName"].as_str().unwrap_or(login).to_string(),
            title: b["broadcastSettings"]["title"].as_str().unwrap_or("").to_string(),
            game_id: n["game"]["id"].as_str().map(String::from),
            game_name: n["game"]["displayName"].as_str().unwrap_or("").to_string(),
            viewer_count: n["viewersCount"].as_u64().unwrap_or(0),
            started_at: n["createdAt"].as_str().map(String::from),
            language: b["broadcastSettings"]["language"].as_str().unwrap_or("").to_string(),
            thumbnail_url: n["previewImageURL"].as_str().unwrap_or("").to_string(),
            avatar_url: b["profileImageURL"].as_str().unwrap_or("").to_string(),
            tags,
            is_live: true,
            costream_count: 0,
            notifications_enabled: false,
        });
    }
    out
}

pub fn parse_twitch_input(raw: &str) -> Option<TwitchTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(url) = Url::parse(trimmed) {
        let host = url.host_str().unwrap_or("").to_lowercase();
        let segs: Vec<&str> = url
            .path_segments()
            .map(|s| s.filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        if host.starts_with("clips.twitch.tv") && !segs.is_empty() {
            return Some(TwitchTarget::Clip(segs[0].to_string()));
        }
        if host.ends_with("twitch.tv") && !segs.is_empty() {
            if segs[0] == "videos" && segs.len() >= 2 {
                let start_secs = url
                    .query_pairs()
                    .find(|(k, _)| k == "t")
                    .map(|(_, v)| parse_hms_timestamp(&v))
                    .unwrap_or(0);
                return Some(TwitchTarget::Vod {
                    id: segs[1].to_string(),
                    start_secs,
                });
            }
            if segs.len() >= 3 && segs[1] == "clip" {
                return Some(TwitchTarget::Clip(segs[2].to_string()));
            }
            return Some(TwitchTarget::Channel(segs[0].to_lowercase()));
        }
    }
    let clean = trimmed.trim_start_matches('@').to_lowercase();
    if clean.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Some(TwitchTarget::Channel(clean))
    } else {
        None
    }
}

fn parse_hms_timestamp(s: &str) -> u64 {
    let mut total = 0u64;
    let mut num = 0u64;
    for ch in s.chars() {
        if let Some(d) = ch.to_digit(10) {
            num = num * 10 + d as u64;
        } else {
            match ch {
                'h' | 'H' => { total += num * 3600; num = 0; }
                'm' | 'M' => { total += num * 60; num = 0; }
                's' | 'S' => { total += num; num = 0; }
                _ => { num = 0; }
            }
        }
    }
    total + num
}

fn parse_vod_hex_rgb(hex: Option<&str>, fallback_seed: &str) -> [u8; 3] {
    if let Some(raw) = hex {
        let s = raw.trim().trim_start_matches('#');
        if s.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&s[0..2], 16),
                u8::from_str_radix(&s[2..4], 16),
                u8::from_str_radix(&s[4..6], 16),
            ) {
                return [r, g, b];
            }
        }
    }
    const PALETTE: [[u8; 3]; 12] = [
        [255, 117, 117],
        [130, 170, 255],
        [105, 219, 124],
        [255, 184, 108],
        [191, 148, 255],
        [255, 121, 198],
        [80, 250, 123],
        [139, 233, 253],
        [241, 250, 140],
        [255, 158, 100],
        [187, 154, 247],
        [122, 162, 247],
    ];
    let hash: usize = fallback_seed
        .bytes()
        .fold(5381usize, |acc, b| acc.wrapping_mul(33).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

pub fn parse_vod_comments_page(data: &Value) -> VodCommentsPage {
    let comments_obj = &data["data"]["video"]["comments"];
    let has_next_page = comments_obj["pageInfo"]["hasNextPage"].as_bool();
    let mut next_cursor: Option<String> = None;
    let mut comments = Vec::new();

    if let Some(edges) = comments_obj["edges"].as_array() {
        for edge in edges {
            if let Some(c) = edge["cursor"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                next_cursor = Some(c.to_string());
            }
            let node = &edge["node"];
            if node.is_null() {
                continue;
            }
            let id = node["id"].as_str().unwrap_or("").to_string();
            let offset_secs = node["contentOffsetSeconds"]
                .as_f64()
                .or_else(|| node["contentOffsetSeconds"].as_i64().map(|v| v as f64))
                .unwrap_or(0.0);
            let offset_ms = (offset_secs * 1000.0).round().max(0.0) as i64;
            let timestamp_ms = node["createdAt"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(0);

            let commenter = &node["commenter"];
            let sender_id = commenter["id"].as_str().unwrap_or("").to_string();
            let sender_login = commenter["login"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("deleted")
                .to_lowercase();
            let sender_display = commenter["displayName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&sender_login)
                .to_string();

            let msg = &node["message"];
            let mut text = String::new();
            let mut twitch_emotes = Vec::new();
            let mut char_pos = 0usize;
            if let Some(frags) = msg["fragments"].as_array() {
                for f in frags {
                    let ft = f["text"].as_str().unwrap_or("");
                    let flen = ft.chars().count();
                    if flen > 0 {
                        if let Some(eid) = f["emote"]["emoteID"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                        {
                            twitch_emotes.push(VodCommentEmote {
                                id: eid.to_string(),
                                start: char_pos,
                                end: char_pos + flen - 1,
                            });
                        }
                        text.push_str(ft);
                        char_pos += flen;
                    }
                }
            }
            if text.trim().is_empty() {
                continue;
            }

            let mut badges = Vec::new();
            let mut badge_pairs = Vec::new();
            let mut is_broadcaster = false;
            let mut is_mod = false;
            let mut is_vip = false;
            if let Some(ub) = msg["userBadges"].as_array() {
                for b in ub {
                    let sid = b["setID"].as_str().unwrap_or("").trim();
                    let ver = b["version"].as_str().unwrap_or("").trim();
                    if sid.is_empty() {
                        continue;
                    }
                    if sid == "broadcaster" {
                        is_broadcaster = true;
                    } else if sid == "moderator" || sid == "lead_moderator" {
                        is_mod = true;
                    } else if sid == "vip" {
                        is_vip = true;
                    }
                    badges.push(sid.to_string());
                    badge_pairs.push((sid.to_string(), ver.to_string()));
                }
            }

            let bits = msg["bitsSpent"].as_u64().unwrap_or(0) as u32;
            let raw_rgb = parse_vod_hex_rgb(msg["userColor"].as_str(), &sender_login);
            comments.push(VodChatComment {
                id,
                offset_ms,
                timestamp_ms,
                sender_id,
                sender_login,
                sender_display,
                color_rgb: raw_rgb,
                raw_color_rgb: raw_rgb,
                badges,
                badge_pairs,
                text,
                twitch_emotes,
                bits,
                is_mod,
                is_vip,
                is_broadcaster,
            });
        }
    }

    VodCommentsPage {
        comments,
        next_cursor,
        has_next_page,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitch_urls_and_logins() {
        match parse_twitch_input("https://www.twitch.tv/Kamet0?xtratv_play=1") {
            Some(TwitchTarget::Channel(c)) => assert_eq!(c, "kamet0"),
            other => panic!("unexpected: {other:?}"),
        }
        match parse_twitch_input("https://www.twitch.tv/videos/2123456789?t=1h5m30s") {
            Some(TwitchTarget::Vod { id, start_secs }) => {
                assert_eq!(id, "2123456789");
                assert_eq!(start_secs, 3930);
            }
            other => panic!("unexpected: {other:?}"),
        }
        match parse_twitch_input("https://clips.twitch.tv/CoolSlug123") {
            Some(TwitchTarget::Clip(s)) => assert_eq!(s, "CoolSlug123"),
            other => panic!("unexpected: {other:?}"),
        }
        match parse_twitch_input("domingo") {
            Some(TwitchTarget::Channel(c)) => assert_eq!(c, "domingo"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn generates_valid_uuid_v4_tx_id_and_formats_points_errors() {
        let tx = new_twitch_tx_id();
        let parts: Vec<&str> = tx.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0].len(), 8);
        assert_eq!(parts[1].len(), 4);
        assert_eq!(parts[2].len(), 4);
        assert!(parts[2].starts_with('4'));
        assert_eq!(parts[3].len(), 4);
        assert_eq!(parts[4].len(), 12);
        assert!(tx.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));

        assert!(format_points_error_code("NOT_ENOUGH_BALANCE").contains("Insufficient"));
        assert!(format_points_error_code("SUB_ONLY_MODE_NOT_ENABLED").contains("Subscriber-Only"));
        assert!(format_points_error_code("EMOTE_ALREADY_UNLOCKED").contains("already unlocked"));
        assert!(format_points_error_code("failed integrity check").contains("TV Code"));
    }

    #[test]
    fn parses_vod_comments_page_with_unicode_emote_offsets_and_nullable_has_next() {
        let sample = json!({
            "data": {
                "video": {
                    "comments": {
                        "pageInfo": { "hasNextPage": null },
                        "edges": [
                            {
                                "cursor": "CUR_1",
                                "node": {
                                    "id": "m1",
                                    "contentOffsetSeconds": 125,
                                    "createdAt": "2026-12-10T10:02:05.000Z",
                                    "commenter": { "id": "42", "login": "Alice", "displayName": "Alice" },
                                    "message": {
                                        "userColor": "#DAA520",
                                        "userBadges": [
                                            { "setID": "", "version": "" },
                                            { "setID": "moderator", "version": "1" }
                                        ],
                                        "fragments": [
                                            { "text": "héhé ", "emote": null },
                                            { "text": "Kappa", "emote": { "emoteID": "25" } }
                                        ]
                                    }
                                }
                            }
                        ]
                    }
                }
            }
        });
        let page = parse_vod_comments_page(&sample);
        assert_eq!(page.has_next_page, None);
        assert_eq!(page.next_cursor.as_deref(), Some("CUR_1"));
        assert_eq!(page.comments.len(), 1);
        let c = &page.comments[0];
        assert_eq!(c.id, "m1");
        assert_eq!(c.offset_ms, 125_000);
        assert_eq!(c.sender_login, "alice");
        assert_eq!(c.color_rgb, [0xDA, 0xA5, 0x20]);
        assert!(c.is_mod);
        assert_eq!(c.badge_pairs, vec![("moderator".to_string(), "1".to_string())]);
        assert_eq!(c.text, "héhé Kappa");
        assert_eq!(c.twitch_emotes.len(), 1);
        assert_eq!(c.twitch_emotes[0].id, "25");
        assert_eq!(c.twitch_emotes[0].start, 5);
        assert_eq!(c.twitch_emotes[0].end, 9);
    }

    #[test]
    fn android_session_device_id_and_platform_client_id_rules() {
        let id1 = anonymous_backup_device_id();
        let id2 = anonymous_backup_device_id();
        assert_eq!(id1.len(), 32);
        assert!(id1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(id1, id2);

        assert!(uses_web_client_id_for_platform("web"));
        assert!(uses_web_client_id_for_platform("ios"));
        assert!(uses_web_client_id_for_platform("ps5"));
        assert!(uses_web_client_id_for_platform(""));
        assert!(!uses_web_client_id_for_platform("android"));
        assert!(!uses_web_client_id_for_platform("ANDROID"));
    }

    #[test]
    fn normalizes_chat_colors_and_parses_chat_identity_badges() {
        assert_eq!(
            normalize_twitch_chat_color("#0000ff"),
            Some(("#0000FF".to_string(), "blue".to_string()))
        );
        assert_eq!(
            normalize_twitch_chat_color("goldenrod"),
            Some(("#DAA520".to_string(), "golden_rod".to_string()))
        );
        assert_eq!(
            normalize_twitch_chat_color("#9146ff"),
            Some(("#9146FF".to_string(), "#9146FF".to_string()))
        );
        assert_eq!(normalize_twitch_chat_color("javascript:alert(1)"), None);
        assert_eq!(normalize_twitch_chat_color("#12345"), None);

        let raw = json!([
            { "id": "1", "setID": "turbo", "version": "1", "title": "Turbo", "description": "Turbo", "imageURL": "https://static-cdn.jtvnw.net/badges/v1/bd444ec6/2" },
            { "id": "1", "setID": "turbo", "version": "1", "title": "Turbo dup", "description": "", "imageURL": "https://static-cdn.jtvnw.net/badges/v1/bd444ec6/2" },
            { "id": "2", "setID": "bad", "version": "1", "title": "Bad", "description": "", "imageURL": "javascript:alert(1)" }
        ]);
        let badges = parse_chat_identity_badges(&raw);
        assert_eq!(badges.len(), 1);
        assert_eq!(badges[0].set_id, "turbo");
    }
}
