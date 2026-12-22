mod discord_rpc;
mod nvdrs;
mod sysmon;

use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::stream;
use parking_lot::{Mutex, RwLock};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tracing_subscriber::EnvFilter;

use xtra_chat::{
    fetch_third_party_emotes, fetch_twitch_badges, fetch_twitch_cheermotes, spawn_chat_session,
    ChatEvent, ChatHandle,
};
use xtra_core::*;
use xtra_hls_proxy::HlsProxyServer;
use xtra_storage::Storage;
use xtra_twitch::{DeviceCodeSession, OfflineFollowedChannel, TwitchClient};

#[derive(Clone, Serialize)]
struct BackendEvent {
    event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    payload: Value,
}

struct AppState {
    token: String,
    paths: AppPaths,
    config: RwLock<AppConfig>,
    storage: Storage,
    twitch: RwLock<TwitchClient>,
    proxy: HlsProxyServer,
    chat_handle: Mutex<Option<ChatHandle>>,
    popout_chats: Mutex<HashMap<String, ChatHandle>>,
    sysmon: Mutex<sysmon::SysMonitor>,
    discord_rpc: discord_rpc::DiscordRpcManager,
    vod_recovery_cancel: Mutex<Option<Arc<std::sync::atomic::AtomicBool>>>,
    events_tx: broadcast::Sender<BackendEvent>,
}

impl AppState {
    fn emit<T: Serialize>(&self, event: &str, payload: &T) {
        if let Ok(val) = serde_json::to_value(payload) {
            let _ = self.events_tx.send(BackendEvent {
                event: event.to_string(),
                target: None,
                payload: val,
            });
        }
    }

    fn emit_to<T: Serialize>(&self, target: &str, event: &str, payload: &T) {
        if let Ok(val) = serde_json::to_value(payload) {
            let _ = self.events_tx.send(BackendEvent {
                event: event.to_string(),
                target: Some(target.to_string()),
                payload: val,
            });
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct PublicAccountInfo {
    user_id: String,
    login: String,
    display_name: String,
    avatar_url: String,
    has_code_token: bool,
    has_web_token: bool,
}

impl From<&AccountInfo> for PublicAccountInfo {
    fn from(a: &AccountInfo) -> Self {
        Self {
            user_id: a.user_id.clone(),
            login: a.login.clone(),
            display_name: a.display_name.clone(),
            avatar_url: a.avatar_url.clone(),
            has_code_token: a.code_token.as_deref().is_some_and(|s| !s.trim().is_empty()),
            has_web_token: a.web_token.as_deref().is_some_and(|s| !s.trim().is_empty()),
        }
    }
}

fn public_accounts(accounts: &[AccountInfo]) -> Vec<PublicAccountInfo> {
    accounts.iter().map(PublicAccountInfo::from).collect()
}

#[derive(Serialize)]
struct BootstrapPayload {
    config: AppConfig,
    proxy_port: u16,
    accounts: Vec<PublicAccountInfo>,
    local_follows: Vec<LocalFollowDto>,
    is_portable: bool,
    data_dir: String,
    version: String,
}

#[derive(Serialize)]
struct LocalFollowDto {
    login: String,
    name: String,
    is_favorite: bool,
    local_only: bool,
}

#[derive(Serialize)]
struct ProxyStatusPayload {
    adblock: AdblockLiveStatus,
    vod_audio: VodAudioState,
}

#[derive(Serialize)]
struct SearchAllPayload {
    live_streams: Vec<StreamInfo>,
    channels: Vec<StreamInfo>,
    categories: Vec<GameInfo>,
    videos: Vec<VideoInfo>,
    tag_streams: Vec<StreamInfo>,
    tag_cursor: Option<String>,
    tag_has_next: bool,
}

#[derive(Serialize)]
struct FollowStatusDto {
    following: bool,
    following_twitch: bool,
    following_local: bool,
    notifications_enabled: bool,
}

#[derive(Serialize)]
struct UserProfileDto {
    id: String,
    display_name: String,
    avatar_url: String,
}

#[derive(Serialize)]
struct SidebarExtrasPayload {
    followed_offline: Vec<OfflineFollowedChannel>,
    recommended_live: Vec<StreamInfo>,
    similar_live: Vec<StreamInfo>,
}

#[derive(Serialize, Deserialize)]
struct FullAppBackup {
    backup_version: u32,
    exported_at: String,
    config: AppConfig,
    stats: StatsDashboardSnapshot,
    local_follows: Vec<(String, String, bool)>,
    streamer_volumes: std::collections::BTreeMap<String, f64>,
    multistream_groups: Vec<MultiStreamGroup>,
}

// ---------------------------------------------------------------------------
// Argument extraction helpers (supports both snake_case and Tauri camelCase!)
// ---------------------------------------------------------------------------

fn snake_to_camel(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut upper_next = false;
    for ch in s.chars() {
        if ch == '_' {
            upper_next = true;
        } else if upper_next {
            out.extend(ch.to_uppercase());
            upper_next = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn get_arg<'a>(args: &'a Value, snake_key: &str) -> Option<&'a Value> {
    let obj = args.as_object()?;
    if let Some(v) = obj.get(snake_key) {
        if !v.is_null() {
            return Some(v);
        }
    }
    let camel = snake_to_camel(snake_key);
    if camel != snake_key {
        if let Some(v) = obj.get(&camel) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

fn req_str(args: &Value, key: &str) -> Result<String, String> {
    match get_arg(args, key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Ok(v.to_string()),
        None => Err(format!("Missing parameter: {key}")),
    }
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    get_arg(args, key).and_then(|v| v.as_str().map(|s| s.to_string()))
}

fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    get_arg(args, key).and_then(|v| v.as_bool())
}

fn opt_f64(args: &Value, key: &str) -> Option<f64> {
    get_arg(args, key).and_then(|v| v.as_f64())
}

fn opt_u64(args: &Value, key: &str) -> Option<u64> {
    get_arg(args, key).and_then(|v| v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64)))
}

fn opt_i64(args: &Value, key: &str) -> Option<i64> {
    get_arg(args, key).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
}

fn opt_u32(args: &Value, key: &str) -> Option<u32> {
    opt_u64(args, key).map(|v| v as u32)
}

fn opt_usize(args: &Value, key: &str) -> Option<usize> {
    opt_u64(args, key).map(|v| v as usize)
}

fn opt_vec_str(args: &Value, key: &str) -> Vec<String> {
    get_arg(args, key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn req_json<T: DeserializeOwned>(args: &Value, key: &str) -> Result<T, String> {
    let val = get_arg(args, key)
        .cloned()
        .ok_or_else(|| format!("Missing parameter: {key}"))?;
    serde_json::from_value(val).map_err(|e| format!("Invalid parameter ({key}): {e}"))
}

fn to_val<T: Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Core helpers
// ---------------------------------------------------------------------------

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let mut child = Command::new("clip.exe")
            .stdin(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        }
        let _ = child.wait();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = text;
    }
    Ok(())
}

fn resolve_chat_auth(
    cfg: &AppConfig,
    accounts: &[AccountInfo],
    allow_anonymous: bool,
) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
    if allow_anonymous && cfg.chat.anonymous_mode {
        return (None, None, None, None);
    }
    let Some(acc) = cfg
        .active_account_id
        .as_deref()
        .and_then(|id| accounts.iter().find(|a| a.user_id == id))
    else {
        return (None, None, None, None);
    };
    if let Some(w) = acc.web_token.as_deref().filter(|s| !s.is_empty()) {
        return (
            Some(w.to_string()),
            Some(xtra_chat::TWITCH_WEB_CLIENT_ID.to_string()),
            Some(acc.user_id.clone()),
            Some(acc.login.clone()),
        );
    }
    if let Some(c) = acc.code_token.as_deref().filter(|s| !s.is_empty()) {
        return (
            Some(c.to_string()),
            Some(xtra_chat::TWITCH_DEVICE_AUTH_CLIENT_ID.to_string()),
            Some(acc.user_id.clone()),
            Some(acc.login.clone()),
        );
    }
    (None, None, Some(acc.user_id.clone()), Some(acc.login.clone()))
}

fn log_emotes_loaded_summary(channel_login: &str, emotes: &std::collections::HashMap<String, xtra_chat::ThirdPartyEmote>) {
    let mut tw_ok = 0usize;
    let mut tw_unlocked = 0usize;
    let mut tw_locked = 0usize;
    let mut stv = 0usize;
    let mut bttv = 0usize;
    let mut ffz = 0usize;
    for e in emotes.values() {
        match e.provider.as_str() {
            "Twitch" => {
                if e.locked {
                    tw_locked += 1;
                } else {
                    tw_ok += 1;
                    if e.scope == "unlocked" {
                        tw_unlocked += 1;
                    }
                }
            }
            "7TV" => stv += 1,
            "BTTV" => bttv += 1,
            "FFZ" => ffz += 1,
            _ => {}
        }
    }
    xtra_core::diag::push(
        "INFO",
        "CHAT",
        "RUST",
        format!(
            "[{channel_login}] Émotes chargées: total={} · Twitch={} (perso/sub={} · verrouillées={}) · 7TV={} · BTTV={} · FFZ={}",
            emotes.len(),
            tw_ok,
            tw_unlocked,
            tw_locked,
            stv,
            bttv,
            ffz
        ),
    );
}

fn apply_account_login(state: &Arc<AppState>, acc: AccountInfo) -> Vec<PublicAccountInfo> {
    let _ = state.storage.upsert_account(&acc);
    let accounts = state.storage.list_accounts().unwrap_or_default();
    let merged = accounts
        .iter()
        .find(|a| a.user_id == acc.user_id)
        .cloned()
        .unwrap_or(acc);

    {
        let mut cfg = state.config.write();
        cfg.active_account_id = Some(merged.user_id.clone());
        let _ = cfg.save(&state.paths.config_file);
        state.proxy.update_config(cfg.clone());
    }

    let new_client = state
        .twitch
        .read()
        .clone()
        .with_tokens(merged.web_token.clone(), merged.code_token.clone());
    *state.twitch.write() = new_client.clone();
    state.proxy.update_twitch(new_client);

    let _ = state.storage.append_log(
        "INFO",
        "Compte",
        &format!("Connexion réussie : {}", merged.display_name),
    );
    let pub_accs = public_accounts(&accounts);
    state.emit("auth-updated", &pub_accs);
    pub_accs
}

fn switch_account_inner(state: &Arc<AppState>, user_id: Option<String>) -> Vec<PublicAccountInfo> {
    let accounts = state.storage.list_accounts().unwrap_or_default();
    {
        let mut cfg = state.config.write();
        cfg.active_account_id = user_id.clone();
        let _ = cfg.save(&state.paths.config_file);
        state.proxy.update_config(cfg.clone());
    }
    let active = user_id
        .as_deref()
        .and_then(|id| accounts.iter().find(|a| a.user_id == id));
    let new_client = match active {
        Some(a) => state
            .twitch
            .read()
            .clone()
            .with_tokens(a.web_token.clone(), a.code_token.clone()),
        None => state.twitch.read().clone().with_tokens(None, None),
    };
    *state.twitch.write() = new_client.clone();
    state.proxy.update_twitch(new_client);
    let pub_accs = public_accounts(&accounts);
    state.emit("auth-updated", &pub_accs);
    pub_accs
}

#[cfg(target_os = "windows")]
fn win32_start_window_drag(hwnd_val: u64) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, HTCAPTION, WM_NCLBUTTONDOWN};
    if hwnd_val == 0 {
        return Ok(());
    }
    unsafe {
        ReleaseCapture();
        PostMessageW(hwnd_val as isize as *mut _, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn win32_start_window_drag(_hwnd_val: u64) -> Result<(), String> {
    Ok(())
}

#[cfg(target_os = "windows")]
fn spawn_parent_watchdog(parent_pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, INFINITE, PROCESS_SYNCHRONIZE,
    };
    std::thread::spawn(move || unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid);
        if handle.is_null() {
            // Parent already gone
            std::process::exit(0);
        }
        let st = WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
        if st == WAIT_OBJECT_0 {
            std::process::exit(0);
        }
    });
}

#[cfg(not(target_os = "windows"))]
fn spawn_parent_watchdog(_parent_pid: u32) {}

// ---------------------------------------------------------------------------
// Command dispatcher
// ---------------------------------------------------------------------------

async fn dispatch_command(
    state: Arc<AppState>,
    cmd: &str,
    args: Value,
) -> Result<Value, String> {
    match cmd {
        "get_bootstrap" => {
            let config = state.config.read().clone();
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let local_follows = state
                .storage
                .list_local_follows_detailed()
                .unwrap_or_default()
                .into_iter()
                .map(|(login, name, _av, is_favorite, local_only)| LocalFollowDto {
                    login,
                    name,
                    is_favorite,
                    local_only,
                })
                .collect();
            to_val(BootstrapPayload {
                config,
                proxy_port: state.proxy.port,
                accounts: public_accounts(&accounts),
                local_follows,
                is_portable: state.paths.is_portable,
                data_dir: state.paths.data_dir.display().to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            })
        }

        "get_system_static_info" => {
            let info = state.sysmon.lock().static_info(
                state.paths.is_portable,
                state.paths.data_dir.display().to_string(),
            );
            to_val(info)
        }

        "sample_app_telemetry" => {
            let sample = state.sysmon.lock().sample();
            to_val(sample)
        }

        "open_data_dir" => {
            let dir = state.paths.data_dir.display().to_string();
            #[cfg(target_os = "windows")]
            {
                std::process::Command::new("explorer.exe")
                    .arg(&dir)
                    .spawn()
                    .map_err(|e| e.to_string())?;
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = dir;
            }
            Ok(Value::Null)
        }

        "save_config" => {
            let mut config: AppConfig = req_json(&args, "config")?;
            if config.gql_device_id.trim().is_empty() {
                let existing_did = state.config.read().gql_device_id.clone();
                if !existing_did.trim().is_empty() {
                    config.gql_device_id = existing_did;
                } else {
                    config.gql_device_id = xtra_twitch::generate_persistent_device_id();
                }
            }
            xtra_core::diag::set_enabled(config.ui.debug_logs_enabled);
            if !config.discord_rpc.enabled {
                state.discord_rpc.disable();
            }
            config
                .save(&state.paths.config_file)
                .map_err(|e| e.to_string())?;
            *state.config.write() = config.clone();
            state.proxy.update_config(config);
            Ok(Value::Null)
        }

        "get_vod_chapters" => {
            let video_id = req_str(&args, "video_id")?;
            let twitch = state.twitch.read().clone();
            let chapters = twitch
                .fetch_vod_chapters(&video_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(chapters)
        }

        "get_channel_chatters" => {
            let login = req_str(&args, "login")?;
            let channel_id = opt_str(&args, "channel_id");
            let twitch = state.twitch.read().clone();
            let info = twitch
                .fetch_channel_chatters(&login, channel_id.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            to_val(info)
        }

        "discord_rpc_update" => {
            let enabled = opt_bool(&args, "enabled").unwrap_or(false);
            let client_id = opt_str(&args, "client_id").unwrap_or_default();
            let activity: Option<discord_rpc::DiscordActivityInput> = args
                .get("activity")
                .and_then(|v| if v.is_null() { None } else { serde_json::from_value(v.clone()).ok() });
            to_val(state.discord_rpc.update(enabled, client_id, activity))
        }

        "discord_rpc_status" => to_val(state.discord_rpc.status()),

        "diag_get_logs" => {
            let since_id = opt_u64(&args, "since_id");
            to_val(xtra_core::diag::snapshot(since_id))
        }

        "diag_push_log" => {
            let level = req_str(&args, "level")?;
            let cat = req_str(&args, "cat")?;
            let msg = req_str(&args, "msg")?;
            xtra_core::diag::push(&level, &cat, "JS", msg);
            Ok(Value::Null)
        }

        "diag_clear_logs" => {
            xtra_core::diag::clear();
            Ok(Value::Null)
        }

        "diag_export_text" => {
            let cat_filter = opt_str(&args, "cat_filter");
            to_val(xtra_core::diag::export_text(cat_filter.as_deref()))
        }

        "fetch_top_streams" => {
            let language = opt_str(&args, "language").unwrap_or_default();
            let game = opt_str(&args, "game");
            let sort = opt_str(&args, "sort");
            let twitch = state.twitch.read().clone();
            let langs = if language.is_empty() || language == "all" {
                vec![]
            } else {
                vec![language]
            };
            let sort_str = sort.as_deref().unwrap_or("VIEWER_COUNT");
            let res = if let Some(g) = game.filter(|s| !s.is_empty()) {
                twitch.fetch_game_streams_sorted(&g, &langs, sort_str, 30).await
            } else {
                twitch.fetch_top_streams_sorted(&langs, sort_str, 30).await
            };
            to_val(res.map_err(|e| e.to_string())?)
        }

        "fetch_top_games" => {
            let twitch = state.twitch.read().clone();
            let res = twitch.fetch_top_games(30).await.map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_top_streams_page" => {
            let languages = opt_vec_str(&args, "languages");
            let game = opt_str(&args, "game");
            let sort = opt_str(&args, "sort");
            let limit = opt_usize(&args, "limit").unwrap_or(24).clamp(1, 30);
            let after = opt_str(&args, "after");
            let twitch = state.twitch.read().clone();
            let sort_str = sort.as_deref().unwrap_or("VIEWER_COUNT");
            let res = if let Some(g) = game.filter(|s| !s.trim().is_empty()) {
                twitch
                    .fetch_game_streams_page(&g, &languages, sort_str, limit, after.as_deref())
                    .await
            } else {
                twitch
                    .fetch_top_streams_page(&languages, sort_str, limit, after.as_deref())
                    .await
            };
            to_val(res.map_err(|e| e.to_string())?)
        }

        "fetch_top_games_page" => {
            let limit = opt_usize(&args, "limit").unwrap_or(30).clamp(1, 48);
            let after = opt_str(&args, "after");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_top_games_page(limit, after.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "search_categories" => {
            let q = req_str(&args, "query")?.trim().to_string();
            if q.is_empty() {
                return to_val(Vec::<GameInfo>::new());
            }
            let twitch = state.twitch.read().clone();
            let res = twitch
                .search_categories(&q, 14)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "search_suggestions" => {
            let query = req_str(&args, "query")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .search_suggestions(&query)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "search_channels" => {
            let query = req_str(&args, "query")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .search_channels(&query, 24)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "search_all" => {
            let q = req_str(&args, "query")?.trim().to_string();
            if q.is_empty() {
                return to_val(SearchAllPayload {
                    live_streams: vec![],
                    channels: vec![],
                    categories: vec![],
                    videos: vec![],
                    tag_streams: vec![],
                    tag_cursor: None,
                    tag_has_next: false,
                });
            }
            let twitch = state.twitch.read().clone();
            let (t1, t2, t3, t4, t5) = (
                twitch.clone(),
                twitch.clone(),
                twitch.clone(),
                twitch.clone(),
                twitch,
            );
            let (q1, q2, q3, q4, q5) = (q.clone(), q.clone(), q.clone(), q.clone(), q);
            let (r_streams, r_channels, r_cats, r_vods, r_tags) = tokio::join!(
                async move { t1.search_streams(&q1, 20).await.unwrap_or_default() },
                async move { t2.search_channels(&q2, 24).await.unwrap_or_default() },
                async move { t3.search_categories(&q3, 18).await.unwrap_or_default() },
                async move { t4.search_videos(&q4, 18).await.unwrap_or_default() },
                async move {
                    t5.fetch_tag_streams_page(&q5, "VIEWER_COUNT", 24, None)
                        .await
                        .ok()
                },
            );
            let (tag_streams, tag_cursor, tag_has_next) = match r_tags {
                Some(p) => (p.streams, p.cursor, p.has_next),
                None => (vec![], None, false),
            };
            to_val(SearchAllPayload {
                live_streams: r_streams,
                channels: r_channels,
                categories: r_cats,
                videos: r_vods,
                tag_streams,
                tag_cursor,
                tag_has_next,
            })
        }

        "fetch_tag_streams_page" => {
            let tag = req_str(&args, "tag")?;
            let sort = opt_str(&args, "sort").unwrap_or_else(|| "VIEWER_COUNT".into());
            let limit = opt_usize(&args, "limit").unwrap_or(24);
            let after = opt_str(&args, "after");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_tag_streams_page(&tag, &sort, limit, after.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_channel_live_status" => {
            let login = req_str(&args, "login")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_channel_live_status(&login)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_channel_points_store" => {
            let login = req_str(&args, "login")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_channel_points_store(&login)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "claim_channel_points_bonus" => {
            let channel_id = req_str(&args, "channel_id")?;
            let claim_id = req_str(&args, "claim_id")?;
            let bonus_points = opt_i64(&args, "bonus_points").unwrap_or(50).max(0) as u64;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .claim_channel_points_bonus(&channel_id, &claim_id)
                .await
                .map_err(|e| e.to_string())?;
            if state.config.read().ui.watch_stats_enabled {
                let _ = state.storage.record_channel_points_chest_claimed(bonus_points);
            }
            to_val(res)
        }

        "redeem_custom_reward" => {
            let channel_id = req_str(&args, "channel_id")?;
            let reward_id = req_str(&args, "reward_id")?;
            let title = req_str(&args, "title")?;
            let cost = opt_i64(&args, "cost").unwrap_or(0);
            let prompt = opt_str(&args, "prompt").unwrap_or_default();
            let text_input = opt_str(&args, "text_input");
            let twitch = state.twitch.read().clone();
            twitch
                .redeem_custom_reward(&channel_id, &reward_id, &title, cost, &prompt, text_input)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "redeem_automatic_reward" => {
            let channel_id = req_str(&args, "channel_id")?;
            let reward_type = req_str(&args, "reward_type")?;
            let cost = opt_i64(&args, "cost").unwrap_or(0);
            let message = opt_str(&args, "message");
            let emote_id = opt_str(&args, "emote_id");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .redeem_automatic_reward(&channel_id, &reward_type, cost, message, emote_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "refresh_channel_emotes" => {
            let channel_id = req_str(&args, "channel_id")?;
            let channel_login = req_str(&args, "channel_login")?;
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let cfg = state.config.read().clone();
            let (tok, cid, uid, _) = resolve_chat_auth(&cfg, &accounts, true);
            let emotes = xtra_chat::fetch_third_party_emotes(
                &channel_id,
                &channel_login,
                tok.as_deref(),
                cid.as_deref(),
                uid.as_deref(),
            )
            .await
            .map_err(|e| e.to_string())?;
            log_emotes_loaded_summary(&channel_login, &emotes);
            state.emit("chat-event", &ChatEvent::EmotesLoaded(emotes));
            Ok(Value::Null)
        }

        "fetch_pinned_chat_message" => {
            let channel_id = req_str(&args, "channel_id")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_pinned_chat_message(&channel_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_active_live_events" => {
            let login = req_str(&args, "login")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_active_live_events(&login)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "vote_in_poll" => {
            let poll_id = req_str(&args, "poll_id")?;
            let choice_id = req_str(&args, "choice_id")?;
            let user_id = req_str(&args, "user_id")?;
            let twitch = state.twitch.read().clone();
            twitch
                .vote_in_poll(&poll_id, &choice_id, &user_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "make_prediction" => {
            let event_id = req_str(&args, "event_id")?;
            let outcome_id = req_str(&args, "outcome_id")?;
            let points = opt_i64(&args, "points").unwrap_or(0);
            let twitch = state.twitch.read().clone();
            twitch
                .make_prediction(&event_id, &outcome_id, points)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "send_watch_heartbeat" => {
            let channel_login = req_str(&args, "channel_login")?;
            let channel_id = req_str(&args, "channel_id")?;
            let stream_id = req_str(&args, "stream_id")?;
            let game_name = opt_str(&args, "game_name");
            let game_id = opt_str(&args, "game_id");
            let twitch = state.twitch.read().clone();
            let active_uid = state.config.read().active_account_id.clone();
            let res = twitch
                .send_minute_watched_beacon(
                    &channel_login,
                    &channel_id,
                    &stream_id,
                    active_uid.as_deref(),
                    game_name.as_deref(),
                    game_id.as_deref(),
                )
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_active_drops" => {
            let channel_login = req_str(&args, "channel_login")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_active_drops(&channel_login)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "claim_drop_reward" => {
            let drop_instance_id = req_str(&args, "drop_instance_id")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .claim_drop_reward(&drop_instance_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_viewer_card" => {
            let login = req_str(&args, "login")?;
            let channel_id = req_str(&args, "channel_id")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_viewer_card(&login, &channel_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_whisper_threads" => {
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_whisper_threads()
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_whisper_messages" => {
            let thread_id = req_str(&args, "thread_id")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_whisper_messages(&thread_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "send_whisper" => {
            let to_user_id = req_str(&args, "to_user_id")?;
            let message = req_str(&args, "message")?;
            let twitch = state.twitch.read().clone();
            let from_uid = state
                .config
                .read()
                .active_account_id
                .clone()
                .unwrap_or_default();
            twitch
                .send_whisper(&from_uid, &to_user_id, &message)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "fetch_followed_live" => {
            let twitch = state.twitch.read().clone();
            let mut results: Vec<StreamInfo> = Vec::new();
            if let Ok(auth_live) = twitch.fetch_followed_live_streams(50).await {
                results.extend(auth_live);
            }
            let local_logins: Vec<String> = state
                .storage
                .list_local_follows_detailed()
                .unwrap_or_default()
                .into_iter()
                .filter(|(_, _, _, _, local_only)| *local_only)
                .map(|(l, _, _, _, _)| l)
                .filter(|l| !results.iter().any(|s| s.channel_login.eq_ignore_ascii_case(l)))
                .collect();
            if !local_logins.is_empty() {
                if let Ok(local_live) = twitch.fetch_users_streams(&local_logins).await {
                    results.extend(local_live.into_iter().filter(|s| s.is_live));
                }
            }
            results.retain(|s| s.is_live && !s.stream_id.is_empty());
            results.sort_by(|a, b| b.viewer_count.cmp(&a.viewer_count));
            to_val(results)
        }

        "fetch_channel_videos" | "fetch_channel_videos_page" => {
            let login = req_str(&args, "login")?;
            let btype = opt_str(&args, "broadcast_type").unwrap_or_else(|| "ARCHIVE".into());
            let sort_val = opt_str(&args, "sort").unwrap_or_else(|| "TIME".into());
            let after = opt_str(&args, "after");
            let twitch = state.twitch.read().clone();
            let mut page = twitch
                .fetch_channel_videos_page(&login, &btype, &sort_val, 24, after.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            let ids: Vec<String> = page.videos.iter().map(|v| v.id.clone()).collect();
            if let Ok(sub_map) = twitch.fetch_sub_only_vod_batch(&ids).await {
                for v in &mut page.videos {
                    if let Some(&is_sub) = sub_map.get(&v.id) {
                        v.is_sub_only = is_sub;
                    }
                }
            }
            if cmd == "fetch_channel_videos" {
                to_val(page.videos)
            } else {
                to_val(page)
            }
        }

        "fetch_channel_clips" | "fetch_channel_clips_page" => {
            let login = req_str(&args, "login")?;
            let f = opt_str(&args, "filter").unwrap_or_else(|| "LAST_WEEK".into());
            let after = opt_str(&args, "after");
            let twitch = state.twitch.read().clone();
            let page = twitch
                .fetch_channel_clips_page(&login, &f, 24, after.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            if cmd == "fetch_channel_clips" {
                to_val(page.clips)
            } else {
                to_val(page)
            }
        }

        "resolve_clip_url" => {
            let slug = req_str(&args, "slug")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .resolve_clip_video_url(&slug)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "check_is_following" => {
            let channel_login = req_str(&args, "channel_login")?;
            let twitch = state.twitch.read().clone();
            if let Ok(true) = twitch.check_is_following(&channel_login).await {
                return to_val(true);
            }
            to_val(state.storage.is_local_only_follow(&channel_login))
        }

        "check_follow_status" => {
            let channel_login = req_str(&args, "channel_login")?;
            let twitch = state.twitch.read().clone();
            let (twitch_following, twitch_notif) = twitch
                .check_follow_and_notifications(&channel_login)
                .await
                .unwrap_or((false, false));
            let is_local = state.storage.is_local_only_follow(&channel_login);
            let local_notif = state
                .config
                .read()
                .ui
                .notified_channels
                .iter()
                .any(|l| l.eq_ignore_ascii_case(&channel_login));
            to_val(FollowStatusDto {
                following: twitch_following || is_local,
                following_twitch: twitch_following,
                following_local: is_local,
                notifications_enabled: if twitch_following {
                    twitch_notif
                } else {
                    is_local && local_notif
                },
            })
        }

        "toggle_channel_notifications" => {
            let login = req_str(&args, "login")?;
            let channel_id = opt_str(&args, "channel_id").unwrap_or_default();
            let enable = opt_bool(&args, "enable").unwrap_or(false);
            let clean = login.trim().to_lowercase();
            let twitch = state.twitch.read().clone();
            let mut cid = channel_id;
            if cid.is_empty() {
                if let Ok((resolved_id, _, _)) = twitch.fetch_user_profile(&clean).await {
                    cid = resolved_id;
                }
            }
            if !cid.is_empty() {
                if let Err(e) = twitch.toggle_channel_notifications(&cid, enable).await {
                    xtra_core::diag::warn(
                        "APP",
                        format!("[notif] Synchro cloche Twitch ({clean}) fallback local: {e}"),
                    );
                }
            }
            let mut cfg = state.config.write();
            cfg.ui.notified_channels.retain(|l| !l.eq_ignore_ascii_case(&clean));
            if enable {
                cfg.ui.notified_channels.push(clean);
            }
            let _ = cfg.save(&state.paths.config_file);
            to_val(enable)
        }

        "send_windows_notification" => {
            // Handled natively in Electron main process via Notification API (no PowerShell spawn).
            Ok(Value::Null)
        }

        "fetch_live_dvr_info" => {
            let channel_login = req_str(&args, "channel_login")?;
            let twitch = state.twitch.read().clone();
            let mut info = twitch
                .fetch_live_dvr_info(&channel_login)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(ref raw_u) = info.low_res_preview_url {
                info.low_res_preview_url = Some(state.proxy.raw_playlist_url(raw_u));
            }
            if !info.available || (info.storyboard.is_none() && info.low_res_preview_url.is_none()) {
                if let Some((direct_url, dur_secs, created_at, preview_url)) =
                    state.proxy.resolve_live_dvr_fallback(&channel_login).await
                {
                    if !info.available {
                        info.available = true;
                        info.direct_dvr_url = Some(direct_url);
                        info.duration_secs = info.duration_secs.max(dur_secs);
                        if info.started_at.is_none() {
                            info.started_at = created_at;
                        }
                    }
                    if info.storyboard.is_none() && info.low_res_preview_url.is_none() {
                        info.low_res_preview_url = preview_url;
                    }
                }
            }
            xtra_core::diag::info(
                "DVR",
                format!(
                    "[{channel_login}] DVR info: avail={} dur={}s vid={:?} direct_sha1={} storyboard={} low_res_preview={}",
                    info.available,
                    info.duration_secs,
                    info.video_id,
                    info.direct_dvr_url.is_some(),
                    info.storyboard.is_some(),
                    info.low_res_preview_url.is_some()
                ),
            );
            to_val(info)
        }

        "fetch_channel_about" => {
            let login = req_str(&args, "login")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_channel_about(&login)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "resolve_preview_url" => {
            let channel = req_str(&args, "channel")?;
            to_val(state.proxy.preview_live_url(&channel))
        }

        "fetch_storyboard" => {
            let seek_previews_url = req_str(&args, "seek_previews_url")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_storyboard(&seek_previews_url)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_user_profile" => {
            let login = req_str(&args, "login")?;
            let twitch = state.twitch.read().clone();
            let (id, display_name, avatar_url) = twitch
                .fetch_user_profile(&login)
                .await
                .map_err(|e| e.to_string())?;
            to_val(UserProfileDto {
                id,
                display_name,
                avatar_url,
            })
        }

        "copy_to_clipboard" => {
            let text = req_str(&args, "text")?;
            copy_to_clipboard(&text)?;
            Ok(Value::Null)
        }

        "switch_account" => {
            let user_id = opt_str(&args, "user_id");
            to_val(switch_account_inner(&state, user_id))
        }

        "disconnect_account_token" => {
            let user_id = req_str(&args, "user_id")?;
            let kind = req_str(&args, "kind")?;
            state
                .storage
                .clear_account_token(&user_id, &kind)
                .map_err(|e| e.to_string())?;
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let active_id = state.config.read().active_account_id.clone();
            let still_exists = active_id
                .as_deref()
                .map(|id| accounts.iter().any(|a| a.user_id == id))
                .unwrap_or(false);
            let next_id = if still_exists {
                active_id
            } else {
                accounts.first().map(|a| a.user_id.clone())
            };
            to_val(switch_account_inner(&state, next_id))
        }

        "complete_web_login" => {
            let token = req_str(&args, "token")?.trim().to_string();
            if token.is_empty() {
                return Err("Token vide".into());
            }
            let client = state.twitch.read().clone();
            let val = client
                .validate_token(&token)
                .await
                .map_err(|e| e.to_string())?;
            let (_, display_name, avatar_url) = client
                .fetch_user_profile(&val.login)
                .await
                .unwrap_or_else(|_| (val.user_id.clone(), val.login.clone(), String::new()));
            let acc = AccountInfo {
                user_id: val.user_id,
                login: val.login,
                display_name,
                avatar_url,
                code_token: None,
                web_token: Some(token),
            };
            let accounts = apply_account_login(&state, acc);
            to_val(accounts)
        }

        "start_code_login" => {
            let client = state.twitch.read().clone();
            let sess: DeviceCodeSession = client
                .request_device_code()
                .await
                .map_err(|e| e.to_string())?;
            let _ = copy_to_clipboard(&sess.user_code);

            let state_arc = state.clone();
            let device_code = sess.device_code.clone();
            let interval = sess.interval.max(5);
            tokio::spawn(async move {
                for _ in 0..60 {
                    tokio::time::sleep(Duration::from_secs(interval)).await;
                    let client = state_arc.twitch.read().clone();
                    if let Ok(Some(token)) = client.poll_device_token(&device_code).await {
                        if let Ok(val) = client.validate_token(&token).await {
                            let (_, display_name, avatar_url) = client
                                .fetch_user_profile(&val.login)
                                .await
                                .unwrap_or_else(|_| {
                                    (val.user_id.clone(), val.login.clone(), String::new())
                                });
                            let acc = AccountInfo {
                                user_id: val.user_id,
                                login: val.login,
                                display_name,
                                avatar_url,
                                code_token: Some(token),
                                web_token: None,
                            };
                            apply_account_login(&state_arc, acc);
                            state_arc.emit("close-activate-window", &true);
                            break;
                        }
                    }
                }
            });

            to_val(sess)
        }

        "resolve_live_url" => {
            let channel = req_str(&args, "channel")?;
            let sliding = opt_bool(&args, "sliding").unwrap_or(false);
            to_val(state.proxy.live_url(&channel, sliding))
        }

        "resolve_swap_backup_url" => {
            let channel = req_str(&args, "channel")?;
            to_val(state.proxy.swap_backup_url(&channel))
        }

        "resolve_vod_url" => {
            let video_id = req_str(&args, "video_id")?;
            let seek_preview = opt_str(&args, "seek_preview");
            let preview = args
                .get("preview")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            to_val(state.proxy.vod_url(&video_id, seek_preview.as_deref(), preview))
        }

        "fetch_recoverable_vods" => {
            let login = req_str(&args, "login")?;
            let list = state.proxy.fetch_recoverable_vods(&login).await?;
            to_val(list)
        }

        "resolve_recoverable_vod" => {
            let login = req_str(&args, "login")?;
            let entry_val = args
                .get("entry")
                .cloned()
                .ok_or_else(|| "Missing entry".to_string())?;
            let entry: xtra_hls_proxy::live_vod::RecoveredStreamEntry =
                serde_json::from_value(entry_val).map_err(|e| format!("Invalid entry: {e}"))?;
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            {
                let mut guard = state.vod_recovery_cancel.lock();
                if let Some(prev) = guard.replace(cancel.clone()) {
                    prev.store(true, std::sync::atomic::Ordering::Release);
                }
            }
            let res = state
                .proxy
                .resolve_recoverable_vod(&login, entry, cancel.clone())
                .await;
            {
                let mut guard = state.vod_recovery_cancel.lock();
                if let Some(cur) = guard.as_ref() {
                    if Arc::ptr_eq(cur, &cancel) {
                        *guard = None;
                    }
                }
            }
            to_val(res)
        }

        "cancel_recoverable_vod" => {
            let mut guard = state.vod_recovery_cancel.lock();
            if let Some(prev) = guard.take() {
                prev.store(true, std::sync::atomic::Ordering::Release);
            }
            Ok(Value::Null)
        }

        "fetch_vod_comments" => {
            let video_id = req_str(&args, "video_id")?;
            let offset_secs = opt_u32(&args, "offset_secs");
            let cursor = opt_str(&args, "cursor");
            let twitch = state.twitch.read().clone();
            let page = twitch
                .fetch_vod_comments(&video_id, offset_secs, cursor.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            to_val(page)
        }

        "fetch_channel_chat_assets" => {
            let channel_login = req_str(&args, "channel_login")?.trim().to_lowercase();
            let mut channel_id = opt_str(&args, "channel_id").unwrap_or_default();
            if channel_id.trim().is_empty() && !channel_login.is_empty() {
                let twitch = state.twitch.read().clone();
                if let Ok((uid, _, _)) = twitch.fetch_user_profile(&channel_login).await {
                    channel_id = uid;
                }
            }
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let cfg = state.config.read().clone();
            let (tok, cid, uid, _) = resolve_chat_auth(&cfg, &accounts, false);
            let (badges_res, emotes_res, cheermotes_res) = tokio::join!(
                fetch_twitch_badges(&channel_login),
                fetch_third_party_emotes(
                    &channel_id,
                    &channel_login,
                    tok.as_deref(),
                    cid.as_deref(),
                    uid.as_deref(),
                ),
                fetch_twitch_cheermotes(&channel_login),
            );
            to_val(json!({
                "channel_id": channel_id,
                "badges": badges_res.unwrap_or_default(),
                "emotes": emotes_res.unwrap_or_default(),
                "cheermotes": cheermotes_res.unwrap_or_default(),
            }))
        }

        "get_proxy_status" => {
            let ch = opt_str(&args, "channel_login").or_else(|| opt_str(&args, "channel"));
            let adblock = match ch {
                Some(ref login) if !login.trim().is_empty() => state.proxy.channel_live_status(login),
                _ => state.proxy.live_status(),
            };
            to_val(ProxyStatusPayload {
                adblock,
                vod_audio: state.proxy.vod_audio_state(),
            })
        }

        "stop_proxy_channel" => {
            let channel = req_str(&args, "channel")?;
            state.proxy.stop_channel(&channel).await;
            Ok(Value::Null)
        }

        "connect_chat" => {
            let channel_login = req_str(&args, "channel_login")?;
            let channel_id = opt_str(&args, "channel_id").unwrap_or_default();
            if let Some(old) = state.chat_handle.lock().take() {
                old.disconnect();
            }
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let cfg = state.config.read().clone();
            let (tok, cid, uid, nick) = resolve_chat_auth(&cfg, &accounts, true);

            let (tx, mut rx) = mpsc::unbounded_channel::<ChatEvent>();
            let ch_log = channel_login.clone();
            let handle = spawn_chat_session(channel_login, channel_id, tok, cid, uid, nick, tx);
            *state.chat_handle.lock() = Some(handle);

            let st = state.clone();
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if let ChatEvent::EmotesLoaded(ref ems) = ev {
                        log_emotes_loaded_summary(&ch_log, ems);
                    }
                    st.emit_to("main", "chat-event", &ev);
                }
            });
            Ok(Value::Null)
        }

        "send_chat_message" => {
            let channel_login = req_str(&args, "channel_login")?;
            let text = req_str(&args, "text")?;
            let reply_parent_msg_id = opt_str(&args, "reply_parent_msg_id");
            if let Some(ref handle) = *state.chat_handle.lock() {
                if state.config.read().ui.watch_stats_enabled {
                    let _ = state.storage.record_chat_message_sent(&channel_login, Some(&text));
                }
                handle.send_message(text, reply_parent_msg_id);
                Ok(Value::Null)
            } else {
                Err("Chat not connected".into())
            }
        }

        "disconnect_chat" => {
            if let Some(old) = state.chat_handle.lock().take() {
                old.disconnect();
            }
            Ok(Value::Null)
        }

        "popout_connect_chat" => {
            let session_id = req_str(&args, "session_id")?;
            let channel_login = req_str(&args, "channel_login")?;
            let channel_id = opt_str(&args, "channel_id").unwrap_or_default();
            if let Some(old) = state.popout_chats.lock().remove(&session_id) {
                old.disconnect();
            }
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let cfg = state.config.read().clone();
            let (tok, cid, uid, nick) = resolve_chat_auth(&cfg, &accounts, true);

            let (tx, mut rx) = mpsc::unbounded_channel::<ChatEvent>();
            let handle = spawn_chat_session(channel_login, channel_id, tok, cid, uid, nick, tx);
            state.popout_chats.lock().insert(session_id.clone(), handle);

            let st = state.clone();
            let target = format!("popout:{session_id}");
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    st.emit_to(&target, "popout-chat-event", &ev);
                }
            });
            Ok(Value::Null)
        }

        "popout_send_chat_message" => {
            let session_id = req_str(&args, "session_id")?;
            let channel_login = req_str(&args, "channel_login")?;
            let text = req_str(&args, "text")?;
            let reply_parent_msg_id = opt_str(&args, "reply_parent_msg_id");
            if let Some(handle) = state.popout_chats.lock().get(&session_id) {
                if state.config.read().ui.watch_stats_enabled {
                    let _ = state.storage.record_chat_message_sent(&channel_login, Some(&text));
                }
                handle.send_message(text, reply_parent_msg_id);
                Ok(Value::Null)
            } else {
                Err("Popout chat not connected".into())
            }
        }

        "get_channel_sent_messages" => {
            let channel_login = req_str(&args, "channel_login")?;
            let limit = opt_i64(&args, "limit").unwrap_or(2000).clamp(1, 5000) as usize;
            let msgs = state
                .storage
                .list_sent_messages_for_channel(&channel_login, limit)
                .map_err(|e| e.to_string())?;
            to_val(msgs)
        }

        "clear_channel_sent_messages" => {
            let channel_login = req_str(&args, "channel_login")?;
            let deleted = state
                .storage
                .clear_sent_messages_for_channel(&channel_login)
                .map_err(|e| e.to_string())?;
            to_val(deleted)
        }

        "delete_sent_message" => {
            let id = opt_i64(&args, "id").ok_or_else(|| "Missing id".to_string())?;
            let deleted = state
                .storage
                .delete_sent_message_by_id(id)
                .map_err(|e| e.to_string())?;
            to_val(deleted)
        }

        "popout_disconnect_chat" => {
            let session_id = req_str(&args, "session_id")?;
            if let Some(old) = state.popout_chats.lock().remove(&session_id) {
                old.disconnect();
            }
            Ok(Value::Null)
        }

        "toggle_follow" => {
            let login = req_str(&args, "login")?;
            let channel_id = opt_str(&args, "channel_id").unwrap_or_default();
            let name = opt_str(&args, "name").unwrap_or_else(|| login.clone());
            let avatar_url = opt_str(&args, "avatar_url").unwrap_or_default();
            let currently_following = opt_bool(&args, "currently_following");

            let local_has = state.storage.is_local_only_follow(&login);
            let is_currently = currently_following.unwrap_or(local_has);
            let want_follow = !is_currently;

            let twitch = state.twitch.read().clone();
            let mut cid = channel_id;
            if cid.is_empty() {
                if let Ok((resolved_id, _, _)) = twitch.fetch_user_profile(&login).await {
                    cid = resolved_id;
                }
            }
            let mut twitch_mutated = false;
            if !cid.is_empty() {
                twitch_mutated = twitch
                    .set_follow_channel(&cid, want_follow)
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                xtra_core::diag::warn(
                    "APP",
                    format!("[follow] Impossible de résoudre l'ID Twitch pour {login}"),
                );
            }

            if !twitch_mutated {
                // Guest mode / unauthenticated: persist as local follow
                if want_follow {
                    state
                        .storage
                        .follow_channel_local(&login, &cid, &name, &avatar_url)
                        .map_err(|e| e.to_string())?;
                } else {
                    state
                        .storage
                        .unfollow_channel_local(&login)
                        .map_err(|e| e.to_string())?;
                }
            } else if !want_follow && local_has {
                // Keep clean state if unfollowing on Twitch and there was also an old mirrored local entry
                let _ = state.storage.unfollow_channel_local(&login);
            }
            let out: Vec<LocalFollowDto> = state
                .storage
                .list_local_follows_detailed()
                .unwrap_or_default()
                .into_iter()
                .map(|(login, name, _av, is_favorite, local_only)| LocalFollowDto {
                    login,
                    name,
                    is_favorite,
                    local_only,
                })
                .collect();
            to_val(out)
        }

        "toggle_local_follow" => {
            let login = req_str(&args, "login")?.trim().to_lowercase();
            let mut cid = opt_str(&args, "channel_id").unwrap_or_default();
            let mut name = opt_str(&args, "name").unwrap_or_else(|| login.clone());
            let mut avatar_url = opt_str(&args, "avatar_url").unwrap_or_default();
            let local_has = state.storage.is_local_only_follow(&login);
            let want_follow = opt_bool(&args, "want_follow").unwrap_or(!local_has);

            if want_follow {
                if cid.is_empty() || avatar_url.is_empty() {
                    let twitch = state.twitch.read().clone();
                    if let Ok((resolved_id, resolved_name, resolved_av)) =
                        twitch.fetch_user_profile(&login).await
                    {
                        if cid.is_empty() {
                            cid = resolved_id;
                        }
                        if name.eq_ignore_ascii_case(&login) && !resolved_name.is_empty() {
                            name = resolved_name;
                        }
                        if avatar_url.is_empty() {
                            avatar_url = resolved_av;
                        }
                    }
                }
                state
                    .storage
                    .follow_channel_local(&login, &cid, &name, &avatar_url)
                    .map_err(|e| e.to_string())?;
            } else {
                state
                    .storage
                    .unfollow_channel_local(&login)
                    .map_err(|e| e.to_string())?;
            }
            let out: Vec<LocalFollowDto> = state
                .storage
                .list_local_follows_detailed()
                .unwrap_or_default()
                .into_iter()
                .map(|(login, name, _av, is_favorite, local_only)| LocalFollowDto {
                    login,
                    name,
                    is_favorite,
                    local_only,
                })
                .collect();
            to_val(out)
        }

        "toggle_favorite" => {
            let login = req_str(&args, "login")?;
            let res = state
                .storage
                .toggle_favorite_channel(&login)
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "get_streamer_volume" => {
            let login = req_str(&args, "login")?;
            to_val(state.storage.get_streamer_volume(&login))
        }

        "set_streamer_volume" => {
            let login = req_str(&args, "login")?;
            let volume = opt_f64(&args, "volume").unwrap_or(80.0);
            state
                .storage
                .set_streamer_volume(&login, volume)
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "list_multistream_groups" => {
            to_val(state.storage.list_multistream_groups().unwrap_or_default())
        }

        "save_multistream_group" => {
            let group: MultiStreamGroup = req_json(&args, "group")?;
            state
                .storage
                .save_multistream_group(&group)
                .map_err(|e| e.to_string())?;
            to_val(state.storage.list_multistream_groups().unwrap_or_default())
        }

        "delete_multistream_group" => {
            let id = req_str(&args, "id")?;
            state
                .storage
                .delete_multistream_group(&id)
                .map_err(|e| e.to_string())?;
            to_val(state.storage.list_multistream_groups().unwrap_or_default())
        }

        "fetch_viewed_videos" => {
            let limit = opt_usize(&args, "limit").unwrap_or(24);
            let twitch = state.twitch.read().clone();
            let exclude_lives = state.config.read().player.exclude_lives_from_continue_watching;
            let res = twitch
                .fetch_viewed_videos(limit, exclude_lives)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "update_viewed_video_position" => {
            let video_id = req_str(&args, "video_id")?;
            let position_secs = opt_u64(&args, "position_secs").unwrap_or(0);
            if !state.config.read().player.sync_vod_history {
                return to_val(false);
            }
            let twitch = state.twitch.read().clone();
            let res = twitch
                .update_viewed_video_position(&video_id, position_secs)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "remove_viewed_video" => {
            let video_id = req_str(&args, "video_id")?;
            let twitch = state.twitch.read().clone();
            let res = twitch
                .remove_viewed_video(&video_id)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "test_hls_proxy" => {
            let url_template = req_str(&args, "url_template")?;
            let ch = opt_str(&args, "channel").unwrap_or_else(|| "sardoche".to_string());
            match state.proxy.test_hls_proxy(&url_template, &ch).await {
                Ok((ms, variants)) => Ok(json!({ "ok": true, "ms": ms, "variants": variants })),
                Err(err) => Ok(json!({ "ok": false, "error": err })),
            }
        }

        "ping_hls_proxy" => {
            let url_template = req_str(&args, "url_template")?;
            match state.proxy.ping_hls_proxy(&url_template).await {
                Ok((ms, has_ping)) => Ok(json!({ "ok": true, "ms": ms, "has_ping": has_ping })),
                Err(err) => Ok(json!({ "ok": false, "error": err })),
            }
        }

        "test_net_proxy" => {
            let proxy_url = req_str(&args, "proxy_url")?;
            match state.proxy.test_net_proxy(&proxy_url).await {
                Ok(ms) => Ok(json!({ "ok": true, "ms": ms })),
                Err(err) => Ok(json!({ "ok": false, "error": err })),
            }
        }

        "get_failed_proxies" => to_val(state.proxy.failed_proxy_hosts()),

        "record_stream_opened" => {
            let login = req_str(&args, "login")?;
            let name = opt_str(&args, "name").unwrap_or_else(|| login.clone());
            let (stats_on, mode) = {
                let cfg = state.config.read();
                (cfg.ui.watch_stats_enabled, cfg.adblock_mode.short_label().to_string())
            };
            if stats_on {
                let _ = state.storage.record_stream_opened(&login, &name);
                let _ = state
                    .storage
                    .append_log("INFO", "Lecteur", &format!("Ouverture de {login} ({mode})"));
            }
            Ok(Value::Null)
        }

        "record_watch_tick" => {
            let (stats_on, mode) = {
                let cfg = state.config.read();
                (cfg.ui.watch_stats_enabled, cfg.adblock_mode.short_label().to_string())
            };
            if !stats_on {
                return Ok(Value::Null);
            }
            let login = req_str(&args, "login")?;
            let name = opt_str(&args, "name").unwrap_or_else(|| login.clone());
            let delta_ms = opt_u64(&args, "delta_ms").unwrap_or(0);
            let delta_bytes = opt_u64(&args, "delta_bytes").unwrap_or(0);
            let game_name = opt_str(&args, "game_name");
            let _ = state.storage.record_watch_tick(
                &login,
                &name,
                delta_ms,
                delta_bytes,
                Some(&mode),
                game_name.as_deref(),
            );
            Ok(Value::Null)
        }

        "record_ad_break" => {
            if !state.config.read().ui.watch_stats_enabled {
                return Ok(Value::Null);
            }
            let login = req_str(&args, "login")?;
            let duration_ms = opt_u64(&args, "duration_ms").unwrap_or(1000);
            let pubs_count = opt_u32(&args, "pubs_count").unwrap_or(1);
            let midroll = opt_bool(&args, "midroll").unwrap_or(false);
            let engine = opt_str(&args, "engine").unwrap_or_default();
            let quality = opt_str(&args, "quality").unwrap_or_default();
            let rec = AdBreakRecord {
                timestamp_ms: chrono::Utc::now().timestamp_millis(),
                channel_login: login.to_lowercase(),
                duration_ms: duration_ms.max(1000),
                pubs_count: pubs_count.max(1),
                midroll,
                engine,
                quality,
            };
            let _ = state.storage.record_ad_break(&rec);
            Ok(Value::Null)
        }

        "fetch_sidebar_extras" => {
            let languages = opt_vec_str(&args, "languages");
            let channel_login = opt_str(&args, "channel_login")
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty());
            let twitch = state.twitch.read().clone();
            let (off_res, personal_res) = tokio::join!(
                twitch.fetch_followed_offline_channels(100),
                twitch.fetch_personal_sidebar_sections(channel_login.as_deref()),
            );
            let mut followed_offline = off_res.unwrap_or_default();
            if let Ok(local) = state.storage.list_local_follows_detailed() {
                for (login, display_name, avatar_url, _is_fav, local_only) in local {
                    if !local_only {
                        continue;
                    }
                    if !followed_offline
                        .iter()
                        .any(|f| f.login.eq_ignore_ascii_case(&login))
                    {
                        followed_offline.push(OfflineFollowedChannel {
                            id: String::new(),
                            login,
                            display_name,
                            avatar_url,
                        });
                    }
                }
            }
            let (mut recommended_live, similar_live) = personal_res.unwrap_or_default();
            if recommended_live.is_empty() {
                recommended_live = twitch
                    .fetch_top_streams_sorted(&languages, "RELEVANCE", 20)
                    .await
                    .unwrap_or_default();
            }
            to_val(SidebarExtrasPayload {
                followed_offline,
                recommended_live,
                similar_live,
            })
        }

        "fetch_similar_channels" => {
            let channel_login = req_str(&args, "channel_login")?;
            let game_name = opt_str(&args, "game_name");
            let languages = opt_vec_str(&args, "languages");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_similar_live_channels(&channel_login, game_name.as_deref(), &languages, 12)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_batch_costream_info" => {
            let channel_ids = opt_vec_str(&args, "channel_ids");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_batch_costream_info(&channel_ids, false)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_channel_costream_info" => {
            let channel_id = req_str(&args, "channel_id")?;
            let twitch = state.twitch.read().clone();
            let map = twitch
                .fetch_batch_costream_info(&[channel_id.clone()], true)
                .await
                .map_err(|e| e.to_string())?;
            to_val(map.get(channel_id.trim()).cloned())
        }

        "fetch_recommended_for_you" => {
            let seed_logins = opt_vec_str(&args, "seed_logins");
            let exclude_logins = opt_vec_str(&args, "exclude_logins");
            let languages = opt_vec_str(&args, "languages");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_recommended_for_you(&seed_logins, &exclude_logins, &languages, 18)
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "fetch_followed_recent_vods" => {
            let logins = opt_vec_str(&args, "logins");
            let limit = opt_usize(&args, "limit").unwrap_or(14).clamp(1, 64);
            let broadcast_type = opt_str(&args, "broadcast_type");
            let twitch = state.twitch.read().clone();
            let mut res = twitch
                .fetch_followed_recent_vods(&logins, limit, broadcast_type.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            let ids: Vec<String> = res.iter().map(|v| v.id.clone()).collect();
            if !ids.is_empty() {
                if let Ok(sub_map) = twitch.fetch_sub_only_vod_batch(&ids).await {
                    for v in &mut res {
                        if let Some(&is_sub) = sub_map.get(&v.id) {
                            v.is_sub_only = is_sub;
                        }
                    }
                }
            }
            to_val(res)
        }

        "fetch_followed_top_clips" => {
            let logins = opt_vec_str(&args, "logins");
            let limit = opt_usize(&args, "limit").unwrap_or(14).clamp(1, 48);
            let period = opt_str(&args, "period");
            let twitch = state.twitch.read().clone();
            let res = twitch
                .fetch_followed_top_clips(&logins, limit, period.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "export_full_backup_json" => {
            let cfg = state.config.read().clone();
            let stats = state
                .storage
                .load_dashboard_snapshot()
                .map_err(|e| e.to_string())?;
            let local_follows = state.storage.list_local_follows().unwrap_or_default();
            let streamer_volumes = state.storage.list_all_streamer_volumes().unwrap_or_default();
            let multistream_groups = state.storage.list_multistream_groups().unwrap_or_default();
            let payload = FullAppBackup {
                backup_version: 2,
                exported_at: chrono::Utc::now().to_rfc3339(),
                config: cfg,
                stats,
                local_follows,
                streamer_volumes,
                multistream_groups,
            };
            to_val(serde_json::to_string_pretty(&payload).map_err(|e| e.to_string())?)
        }

        "import_full_backup_json" => {
            let raw_json = req_str(&args, "raw_json")?;
            if let Ok(full) = serde_json::from_str::<FullAppBackup>(&raw_json) {
                let active_acc = state.config.read().active_account_id.clone();
                let mut next_cfg = full.config;
                next_cfg.active_account_id = active_acc;
                next_cfg
                    .save(&state.paths.config_file)
                    .map_err(|e| e.to_string())?;
                *state.config.write() = next_cfg.clone();
                state.proxy.update_config(next_cfg);

                let stats_raw = serde_json::to_string(&full.stats).map_err(|e| e.to_string())?;
                let merged = state.storage.import_stats_json(&stats_raw).unwrap_or(0);
                for (login, name, is_fav) in &full.local_follows {
                    let _ = state.storage.follow_channel_local(login, "", name, "");
                    if *is_fav {
                        let _ = state.storage.toggle_favorite_channel(login);
                    }
                }
                for (login, vol) in &full.streamer_volumes {
                    let _ = state.storage.set_streamer_volume(login, *vol);
                }
                for grp in &full.multistream_groups {
                    let _ = state.storage.save_multistream_group(grp);
                }
                return to_val(json!({
                    "kind": "full",
                    "merged": merged,
                    "follows": full.local_follows.len(),
                    "groups": full.multistream_groups.len(),
                }));
            }
            let merged = state
                .storage
                .import_stats_json(&raw_json)
                .map_err(|e| e.to_string())?;
            to_val(json!({
                "kind": "stats",
                "merged": merged,
            }))
        }

        "get_dashboard_snapshot" => {
            to_val(state.storage.load_dashboard_snapshot().unwrap_or_default())
        }

        "reset_stats" => {
            state.storage.reset_stats().map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "export_stats_json" => {
            let res = state
                .storage
                .export_stats_json()
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "import_stats_json" => {
            let raw_json = req_str(&args, "raw_json")?;
            let res = state
                .storage
                .import_stats_json(&raw_json)
                .map_err(|e| e.to_string())?;
            to_val(res)
        }

        "check_active_web_token_matches" => {
            let candidate = opt_str(&args, "token").unwrap_or_default();
            let cand = candidate.trim();
            if cand.is_empty() {
                return to_val(false);
            }
            let active_id = state.config.read().active_account_id.clone();
            let accounts = state.storage.list_accounts().unwrap_or_default();
            let matches = active_id
                .as_deref()
                .and_then(|id| accounts.iter().find(|a| a.user_id == id))
                .and_then(|a| a.web_token.as_deref())
                .map(|w| w.trim() == cand)
                .unwrap_or(false);
            to_val(matches)
        }

        "fetch_chat_identity" => {
            let channel_login = opt_str(&args, "channel_login").unwrap_or_default();
            let channel_id = opt_str(&args, "channel_id");
            let client = state.twitch.read().clone();
            let info = client
                .fetch_chat_identity(&channel_login, channel_id.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            to_val(info)
        }

        "update_chat_color" => {
            let color = req_str(&args, "color")?;
            let user_id = state.config.read().active_account_id.clone().unwrap_or_default();
            let client = state.twitch.read().clone();
            let saved = client
                .update_chat_color(&user_id, &color)
                .await
                .map_err(|e| e.to_string())?;
            to_val(json!({ "color": saved }))
        }

        "select_global_badge" => {
            let set_id = opt_str(&args, "set_id").unwrap_or_default();
            let version = opt_str(&args, "version").unwrap_or_default();
            let client = state.twitch.read().clone();
            client
                .select_global_badge(&set_id, &version)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "select_channel_badge" => {
            let channel_id = req_str(&args, "channel_id")?;
            let set_id = opt_str(&args, "set_id").unwrap_or_default();
            let version = opt_str(&args, "version").unwrap_or_default();
            let client = state.twitch.read().clone();
            client
                .select_channel_badge(&channel_id, &set_id, &version)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }

        "win32_start_drag" => {
            let hwnd = opt_u64(&args, "hwnd").unwrap_or(0);
            win32_start_window_drag(hwnd)?;
            Ok(Value::Null)
        }

        _ => Err(format!("Commande RPC inconnue : {cmd}")),
    }
}

// ---------------------------------------------------------------------------
// HTTP / NDJSON event stream handlers
// ---------------------------------------------------------------------------

fn check_auth(state: &AppState, headers: &HeaderMap, query_token: Option<&str>) -> bool {
    if state.token.is_empty() {
        return true;
    }
    if let Some(h) = headers.get("x-xtra-token").and_then(|v| v.to_str().ok()) {
        if h == state.token {
            return true;
        }
    }
    if let Some(q) = query_token {
        if q == state.token {
            return true;
        }
    }
    false
}

async fn rpc_handler(
    State(state): State<Arc<AppState>>,
    Path(cmd): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !check_auth(&state, &headers, None) {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Unauthorized" }))).into_response();
    }
    let args: Value = if body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("JSON invalide: {e}") })),
                )
                    .into_response();
            }
        }
    };

    match dispatch_command(state, &cmd, args).await {
        Ok(val) => (StatusCode::OK, Json(json!({ "ok": true, "data": val }))).into_response(),
        Err(err) => (StatusCode::OK, Json(json!({ "ok": false, "error": err }))).into_response(),
    }
}

async fn events_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !check_auth(&state, &headers, q.get("token").map(|s| s.as_str())) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let rx = state.events_tx.subscribe();
    let s = stream::unfold(rx, |mut rx| async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if let Ok(mut line) = serde_json::to_string(&ev) {
                        line.push('\n');
                        return Some((Ok::<_, std::io::Error>(axum::body::Bytes::from(line)), rx));
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/x-ndjson; charset=utf-8")
        .header("Cache-Control", "no-cache")
        .body(Body::from_stream(s))
        .unwrap()
}

async fn health_handler() -> Json<Value> {
    Json(json!({ "ok": true }))
}

fn parse_parent_pid() -> Option<u32> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--parent-pid" {
            if let Some(v) = args.next() {
                if let Ok(pid) = v.parse::<u32>() {
                    return Some(pid);
                }
            }
        }
    }
    None
}

fn parse_host_exe() -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--host-exe" {
            if let Some(v) = args.next() {
                if !v.trim().is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let parent_pid = parse_parent_pid();
    if let Some(pid) = parent_pid {
        spawn_parent_watchdog(pid);
    }

    let host_exe = parse_host_exe();
    let nv_drs_outcome = match host_exe.as_deref() {
        Some(exe) => nvdrs::ensure_nvidia_drs_profile(exe),
        None => nvdrs::NvDrsOutcome::NotNvidia,
    };

    let token = std::env::var("XTRA_BACKEND_TOKEN").unwrap_or_default();
    let paths = AppPaths::resolve();
    let mut config = AppConfig::load_or_default(&paths.config_file);
    if config.gql_device_id.trim().is_empty() {
        config.gql_device_id = xtra_twitch::generate_persistent_device_id();
        let _ = config.save(&paths.config_file);
    }
    xtra_core::diag::set_enabled(config.ui.debug_logs_enabled);
    let storage = Storage::open(&paths.db_file)
        .unwrap_or_else(|_| Storage::open_in_memory().expect("in-memory sqlite"));
    let accounts = storage.list_accounts().unwrap_or_default();

    let active_acc = config
        .active_account_id
        .as_deref()
        .and_then(|id| accounts.iter().find(|a| a.user_id == id));

    let mut twitch = TwitchClient::new(&config.gql_client_id_web, &config.gql_client_id_android)
        .expect("HTTP client init")
        .with_device_id(&config.gql_device_id);
    if let Some(acc) = active_acc {
        twitch = twitch.with_tokens(acc.web_token.clone(), acc.code_token.clone());
    }

    let proxy = HlsProxyServer::start(twitch.clone(), config.clone())
        .await
        .expect("Failed to start local Rust HLS proxy");

    let _ = storage.append_log(
        "INFO",
        "Proxy",
        &format!("Proxy HLS Rust prêt sur 127.0.0.1:{}", proxy.port),
    );
    xtra_core::diag::info(
        "APP",
        format!(
            "XtraPlus Desktop (Electron) v{} démarré · proxy=127.0.0.1:{} · adblock={:?} · codecs={}",
            env!("CARGO_PKG_VERSION"),
            proxy.port,
            config.adblock_mode,
            config.player.supported_codecs
        ),
    );
    if let Some(exe) = host_exe.as_deref() {
        match &nv_drs_outcome {
            nvdrs::NvDrsOutcome::Created { settings_applied } => {
                xtra_core::diag::info(
                    "APP",
                    format!(
                        "NVIDIA DRS: profil 'XtraPlus Desktop' créé pour {exe} ({settings_applied} réglages G-SYNC/Overlay désactivés)"
                    ),
                );
            }
            nvdrs::NvDrsOutcome::AlreadyPresent => {
                xtra_core::diag::info(
                    "APP",
                    format!("NVIDIA DRS: profil déjà actif pour {exe} (G-SYNC=Fixed Refresh)"),
                );
            }
            nvdrs::NvDrsOutcome::Error(e) => {
                xtra_core::diag::warn(
                    "APP",
                    format!("NVIDIA DRS: non appliqué pour {exe} ({e})"),
                );
            }
            nvdrs::NvDrsOutcome::NotNvidia => {}
        }
    }

    let (events_tx, _) = broadcast::channel::<BackendEvent>(2048);

    let app_state = Arc::new(AppState {
        token,
        paths,
        config: RwLock::new(config),
        storage,
        twitch: RwLock::new(twitch),
        proxy,
        chat_handle: Mutex::new(None),
        popout_chats: Mutex::new(HashMap::new()),
        sysmon: Mutex::new(sysmon::SysMonitor::new(parent_pid)),
        discord_rpc: discord_rpc::DiscordRpcManager::start(),
        vod_recovery_cancel: Mutex::new(None),
        events_tx,
    });

    // Background avatar refresh for accounts missing an avatar
    {
        let st = app_state.clone();
        tokio::spawn(async move {
            let mut updated = false;
            let client = st.twitch.read().clone();
            for acc in st.storage.list_accounts().unwrap_or_default() {
                if acc.avatar_url.is_empty() {
                    if let Ok((_, dn, av)) = client.fetch_user_profile(&acc.login).await {
                        if !av.is_empty() {
                            let _ = st.storage.update_account_avatar(&acc.user_id, &dn, &av);
                            updated = true;
                        }
                    }
                }
            }
            if updated {
                if let Ok(accs) = st.storage.list_accounts() {
                    st.emit("auth-updated", &public_accounts(&accs));
                }
            }
        });
    }

    let router = Router::new()
        .route("/health", get(health_handler))
        .route("/events", get(events_handler))
        .route("/rpc/:cmd", post(rpc_handler))
        .with_state(app_state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("Failed to bind xtra-backend RPC listener");
    let rpc_port = listener.local_addr().unwrap().port();

    // Signal Electron main process that both HLS proxy & RPC server are ready!
    let ready_line = json!({
        "ready": true,
        "port": rpc_port,
        "proxy_port": app_state.proxy.port,
        "version": env!("CARGO_PKG_VERSION"),
        "nv_drs": nv_drs_outcome.as_tag(),
    });
    println!("{ready_line}");
    let _ = std::io::stdout().flush();

    axum::serve(listener, router)
        .await
        .expect("xtra-backend server error");
}
