use anyhow::Result;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

pub const TWITCH_IRC_WS: &str = "wss://irc-ws.chat.twitch.tv:443";
pub const TWITCH_PUBSUB_WS: &str = "wss://pubsub-edge.twitch.tv";
pub const TWITCH_WEB_CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
pub const TWITCH_DEVICE_AUTH_CLIENT_ID: &str = "ue6666qo983tsx6so1t0vnawi233wa";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RaidInfo {
    pub target_login: String,
    pub target_display_name: String,
    pub target_avatar_url: String,
    pub viewer_count: u64,
    pub countdown_secs: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TwitchEmoteRange {
    pub id: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TwitchGifRange {
    pub id: String,
    pub url: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BadgeAsset {
    pub image_url: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheermoteTier {
    pub min_bits: u32,
    pub color: String,
    pub image_url: String,
    pub hd_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheermoteAsset {
    pub prefix: String,
    /// "global" | "channel"
    pub scope: String,
    pub tiers: Vec<CheermoteTier>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoomStateInfo {
    /// -1 = off, 0 = any follower, >0 = follow duration in minutes
    pub followers_only: i32,
    /// 0 = off, >0 = seconds between messages
    pub slow: u32,
    pub subs_only: bool,
    pub emote_only: bool,
    pub r9k: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserStateInfo {
    pub is_subscriber: bool,
    pub is_mod: bool,
    pub is_vip: bool,
    pub is_broadcaster: bool,
    #[serde(default)]
    pub badges: Vec<String>,
    #[serde(default)]
    pub badge_pairs: Vec<(String, String)>,
    #[serde(default)]
    pub sub_months: Option<u32>,
    #[serde(default)]
    pub color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub raw_color_rgb: Option<[u8; 3]>,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub timestamp_ms: i64,
    pub sender_login: String,
    pub sender_display: String,
    pub color_rgb: [u8; 3],
    #[serde(default)]
    pub raw_color_rgb: [u8; 3],
    pub badges: Vec<String>,
    /// Exact `(set_id, version)` badge pairs for rendering real Twitch badge images
    #[serde(default)]
    pub badge_pairs: Vec<(String, String)>,
    #[serde(default)]
    pub sub_months: Option<u32>,
    pub text: String,
    pub twitch_emotes: Vec<TwitchEmoteRange>,
    /// Native Twitch chat GIPHY GIFs (`gifs` IRCv3 tag), rendered inline in chat when enabled.
    #[serde(default)]
    pub twitch_gifs: Vec<TwitchGifRange>,
    /// Total Bits cheered in this message (`bits` IRCv3 tag), or `0` for regular messages.
    #[serde(default)]
    pub bits: u32,
    pub is_notice: bool,
    #[serde(default)]
    pub notice_msg_id: Option<String>,
    #[serde(default)]
    pub notice_header: Option<String>,
    #[serde(default)]
    pub notice_color: Option<String>,
    /// Structured notice parameters (`plan`, `months`, `streak`, `recipient`, `count`, `raider`, `viewers`, `value`, `threshold`, `system_msg`, `raw_body`) so the UI formats chat system notices in all 15 languages.
    #[serde(default)]
    pub notice_params: HashMap<String, String>,
    pub is_first_msg: bool,
    pub is_mod: bool,
    pub is_vip: bool,
    pub is_broadcaster: bool,
    pub reply_parent_user: Option<String>,
    pub reply_parent_msg_id: Option<String>,
    pub reply_parent_msg_body: Option<String>,
    #[serde(default)]
    pub reply_thread_parent_msg_id: Option<String>,
    #[serde(default)]
    pub reply_thread_parent_user: Option<String>,
    /// Populated by Twitch IRCv3 during Shared Chat (`source-room-id` tag) when a message originates from a partner channel.
    #[serde(default)]
    pub source_room_id: Option<String>,
    /// True when loaded from recent-messages history (`historical=1`) so the UI renders it immediately in chronological order.
    #[serde(default)]
    pub is_historical: bool,
    pub repeat_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThirdPartyEmote {
    pub code: String,
    pub provider: String,
    /// "channel" | "unlocked" | "global"
    pub scope: String,
    pub url: String,
    pub animated: bool,
    pub zero_width: bool,
    #[serde(default)]
    pub locked: bool,
    /// Preserves deterministic provider API ordering across JSON HashMap serialization
    #[serde(default)]
    pub order: u32,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub hd_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteMessageInfo {
    pub msg_id: String,
    #[serde(default)]
    pub login: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClearUserInfo {
    pub login: String,
    #[serde(default)]
    pub duration_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum ChatEvent {
    Connected(String),
    Message(ChatMessage),
    DeleteMessage(DeleteMessageInfo),
    ClearUser(ClearUserInfo),
    ClearChatAll,
    EmotesLoaded(HashMap<String, ThirdPartyEmote>),
    BadgesLoaded(HashMap<String, BadgeAsset>),
    CheermotesLoaded(HashMap<String, CheermoteAsset>),
    RoomState(RoomStateInfo),
    UserState(UserStateInfo),
    RaidUpdate(RaidInfo),
    RaidGo(RaidInfo),
    RaidCancel,
    PredictionUpdate(serde_json::Value),
    PollUpdate(serde_json::Value),
    PinnedChatUpdate(Option<serde_json::Value>),
    HypeTrainUpdate(Option<serde_json::Value>),
    Disconnected(String),
}

pub enum ChatCommand {
    SendMessage {
        text: String,
        reply_parent_msg_id: Option<String>,
    },
    Disconnect,
}

pub struct ChatHandle {
    pub cmd_tx: mpsc::UnboundedSender<ChatCommand>,
    bg_tasks: std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl ChatHandle {
    pub fn send_message(&self, text: String, reply_parent_msg_id: Option<String>) {
        let _ = self.cmd_tx.send(ChatCommand::SendMessage {
            text,
            reply_parent_msg_id,
        });
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(ChatCommand::Disconnect);
        if let Ok(mut tasks) = self.bg_tasks.lock() {
            for h in tasks.drain(..) {
                h.abort();
            }
        }
    }
}

impl Drop for ChatHandle {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// Connects to Twitch live chat over TLS WebSocket (`wss://irc-ws.chat.twitch.tv:443`),
/// fetches recent messages (Robotty) + global & channel 7TV / BTTV / FFZ emote URLs in parallel.
pub fn spawn_chat_session(
    channel_login: String,
    channel_id: String,
    oauth_token: Option<String>,
    client_id: Option<String>,
    user_id: Option<String>,
    nick: Option<String>,
    event_tx: mpsc::UnboundedSender<ChatEvent>,
) -> ChatHandle {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ChatCommand>();
    let ch = channel_login.trim().to_lowercase();

    let mut bg_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::with_capacity(4);

    // Load Twitch (global + user unlocked + channel) + 7TV / BTTV / FFZ global & channel emotes in background
    {
        let cid = channel_id.clone();
        let ch_em = ch.clone();
        let tok_em = oauth_token.clone();
        let client_id_em = client_id.clone();
        let uid_em = user_id.clone();
        let tx = event_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            if let Ok(emotes) = fetch_third_party_emotes(
                &cid,
                &ch_em,
                tok_em.as_deref(),
                client_id_em.as_deref(),
                uid_em.as_deref(),
            )
            .await
            {
                let _ = tx.send(ChatEvent::EmotesLoaded(emotes));
            }
        }));
    }

    // Load real Twitch global + channel chat badge images in background (zero auth required!)
    {
        let ch_bg = ch.clone();
        let tx = event_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            if let Ok(badges) = fetch_twitch_badges(&ch_bg).await {
                let _ = tx.send(ChatEvent::BadgesLoaded(badges));
            }
        }));
    }

    // Load global + custom partner Twitch Cheermotes in background (zero auth required!)
    {
        let ch_cm = ch.clone();
        let tx = event_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            if let Ok(cheermotes) = fetch_twitch_cheermotes(&ch_cm).await {
                let _ = tx.send(ChatEvent::CheermotesLoaded(cheermotes));
            }
        }));
    }

    // Load recent messages via Robotty API
    {
        let ch_hist = ch.clone();
        let tx = event_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            if let Ok(msgs) = fetch_recent_messages(&ch_hist, 45).await {
                for m in msgs {
                    let _ = tx.send(ChatEvent::Message(m));
                }
            }
        }));
    }

    // Subscribe to Twitch PubSub outgoing raid events (`raid.<channel_id>`) while chat session is active!
    if !channel_id.trim().is_empty() {
        let cid_raid = channel_id.trim().to_string();
        let tx_raid = event_tx.clone();
        bg_tasks.push(tokio::spawn(async move {
            run_raid_pubsub_listener(cid_raid, tx_raid).await;
        }));
    }

    let irc_task = tokio::spawn(async move {
        let my_nick_lower = nick.as_deref().map(|s| s.to_lowercase());
        let mut read_only_anon = oauth_token.is_none() || nick.is_none();
        let mut banned_read_only = false;
        let mut reconnect_backoff_secs: u64 = 2;
        let mut room_state = RoomStateInfo {
            followers_only: -1,
            slow: 0,
            subs_only: false,
            emote_only: false,
            r9k: false,
        };

        'reconnect: loop {
            let ws_stream = match connect_async(TWITCH_IRC_WS).await {
                Ok((s, _)) => {
                    reconnect_backoff_secs = 2;
                    s
                }
                Err(_) => {
                    let _ = event_tx.send(ChatEvent::Disconnected(
                        "Reconnexion au chat en cours…".into(),
                    ));
                    let wait = std::time::Duration::from_secs(reconnect_backoff_secs);
                    reconnect_backoff_secs = (reconnect_backoff_secs * 2).min(30);
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => continue 'reconnect,
                        cmd = cmd_rx.recv() => {
                            if matches!(cmd, None | Some(ChatCommand::Disconnect)) {
                                break 'reconnect;
                            }
                            continue 'reconnect;
                        }
                    }
                }
            };
            let (mut write, mut read) = ws_stream.split();

            let _ = write
                .send(Message::Text("CAP REQ :twitch.tv/tags twitch.tv/commands".into()))
                .await;

            if !read_only_anon {
                if let (Some(tok), Some(user)) = (oauth_token.as_deref(), nick.as_deref()) {
                    let _ = write.send(Message::Text(format!("PASS oauth:{tok}"))).await;
                    let _ = write
                        .send(Message::Text(format!("NICK {}", user.to_lowercase())))
                        .await;
                }
            } else {
                let anon = format!("justinfan{}", 10000 + (Utc::now().timestamp_millis() % 89999));
                let _ = write.send(Message::Text("PASS SCHMOOPIIE".into())).await;
                let _ = write.send(Message::Text(format!("NICK {anon}"))).await;
            }
            let _ = write.send(Message::Text(format!("JOIN #{ch}"))).await;
            let _ = event_tx.send(ChatEvent::Connected(ch.clone()));

            let mut switch_to_anon = false;

            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            ChatCommand::SendMessage { text, reply_parent_msg_id } => {
                                if banned_read_only {
                                    let _ = event_tx.send(ChatEvent::Message(ChatMessage {
                                        id: format!("local-ban-{}", Utc::now().timestamp_millis()),
                                        timestamp_ms: Utc::now().timestamp_millis(),
                                        sender_login: "twitch".into(),
                                        sender_display: "Twitch".into(),
                                        color_rgb: [169, 112, 255],
                                        raw_color_rgb: [169, 112, 255],
                                        badges: Vec::new(),
                                        badge_pairs: Vec::new(),
                                        sub_months: None,
                                        text: "You are banned from this chat.".into(),
                                        twitch_emotes: Vec::new(),
                                        twitch_gifs: Vec::new(),
                                        bits: 0,
                                        is_notice: true,
                                        notice_msg_id: Some("msg_banned".into()),
                                        notice_header: None,
                                        notice_color: None,
                                        notice_params: HashMap::new(),
                                        is_first_msg: false,
                                        is_mod: false,
                                        is_vip: false,
                                        is_broadcaster: false,
                                        reply_parent_user: None,
                                        reply_parent_msg_id: None,
                                        reply_parent_msg_body: None,
                                        reply_thread_parent_msg_id: None,
                                        reply_thread_parent_user: None,
                                        source_room_id: None,
                                        is_historical: false,
                                        repeat_count: 1,
                                    }));
                                    continue;
                                }
                                let clean = text.replace(['\r', '\n'], " ");
                                if !clean.trim().is_empty() {
                                    let raw_cmd = if let Some(pid) = reply_parent_msg_id.filter(|s| !s.is_empty()) {
                                        format!("@reply-parent-msg-id={pid} PRIVMSG #{ch} :{clean}")
                                    } else {
                                        format!("PRIVMSG #{ch} :{clean}")
                                    };
                                    let _ = write.send(Message::Text(raw_cmd)).await;
                                }
                            }
                            ChatCommand::Disconnect => {
                                let _ = write.close().await;
                                break 'reconnect;
                            }
                        }
                    }
                    msg = read.next() => {
                        match msg {
                            Some(Ok(Message::Text(raw))) => {
                                for line in raw.lines() {
                                    let line = line.trim();
                                    if line.starts_with("PING") {
                                        let pong = line.replacen("PING", "PONG", 1);
                                        let _ = write.send(Message::Text(pong)).await;
                                    } else if apply_irc_roomstate(line, &mut room_state) {
                                        let _ = event_tx.send(ChatEvent::RoomState(room_state.clone()));
                                    } else if let Some(us) = parse_irc_userstate(line) {
                                        let _ = event_tx.send(ChatEvent::UserState(us));
                                    } else if let Some(ev) = parse_irc_moderation(line) {
                                        if !read_only_anon {
                                            if let (ChatEvent::ClearUser(ref info), Some(ref me)) = (&ev, &my_nick_lower) {
                                                if info.duration_secs.is_none() && &info.login == me {
                                                    banned_read_only = true;
                                                    switch_to_anon = true;
                                                }
                                            }
                                        }
                                        let _ = event_tx.send(ev);
                                    } else if let Some(parsed) = parse_irc_line(line) {
                                        if !read_only_anon
                                            && parsed.is_notice
                                            && parsed.notice_msg_id.as_deref() == Some("msg_banned")
                                        {
                                            banned_read_only = true;
                                            switch_to_anon = true;
                                        }
                                        let _ = event_tx.send(ChatEvent::Message(parsed));
                                    }
                                }
                                if switch_to_anon {
                                    // Banned on this channel: seamlessly reconnect IRC as anonymous
                                    // `justinfan` read-only so live chat messages keep streaming!
                                    let _ = write.close().await;
                                    read_only_anon = true;
                                    continue 'reconnect;
                                }
                            }
                            Some(Ok(Message::Close(_))) | None => {
                                let _ = event_tx.send(ChatEvent::Disconnected("Disconnected from chat — reconnecting…".into()));
                                let wait = std::time::Duration::from_secs(reconnect_backoff_secs);
                                reconnect_backoff_secs = (reconnect_backoff_secs * 2).min(30);
                                tokio::select! {
                                    _ = tokio::time::sleep(wait) => continue 'reconnect,
                                    cmd = cmd_rx.recv() => {
                                        if matches!(cmd, None | Some(ChatCommand::Disconnect)) {
                                            break 'reconnect;
                                        }
                                        continue 'reconnect;
                                    }
                                }
                            }
                            Some(Err(e)) => {
                                let _ = event_tx.send(ChatEvent::Disconnected(format!("Chat error: {e} — reconnecting…")));
                                let wait = std::time::Duration::from_secs(reconnect_backoff_secs);
                                reconnect_backoff_secs = (reconnect_backoff_secs * 2).min(30);
                                tokio::select! {
                                    _ = tokio::time::sleep(wait) => continue 'reconnect,
                                    cmd = cmd_rx.recv() => {
                                        if matches!(cmd, None | Some(ChatCommand::Disconnect)) {
                                            break 'reconnect;
                                        }
                                        continue 'reconnect;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    });
    bg_tasks.push(irc_task);

    ChatHandle {
        cmd_tx,
        bg_tasks: std::sync::Mutex::new(bg_tasks),
    }
}

async fn run_raid_pubsub_listener(
    channel_id: String,
    event_tx: mpsc::UnboundedSender<ChatEvent>,
) {
    let Ok((ws_stream, _)) = connect_async(TWITCH_PUBSUB_WS).await else {
        return;
    };
    let (mut write, mut read) = ws_stream.split();
    let listen_msg = serde_json::json!({
        "type": "LISTEN",
        "nonce": format!("ch_{channel_id}"),
        "data": {
            "topics": [
                format!("raid.{channel_id}"),
                format!("predictions-channel-v1.{channel_id}"),
                format!("polls.{channel_id}"),
                format!("pinned-chat-updates-v1.{channel_id}"),
                format!("hype-train-events-v1.{channel_id}")
            ]
        }
    });
    if write
        .send(Message::Text(listen_msg.to_string()))
        .await
        .is_err()
    {
        return;
    }

    let mut ping_interval = tokio::time::interval(std::time::Duration::from_secs(240));
    ping_interval.tick().await;
    loop {
        tokio::select! {
            _ = ping_interval.tick() => {
                if write.send(Message::Text(r#"{"type":"PING"}"#.into())).await.is_err() {
                    break;
                }
            }
            msg = read.next() => {
                match msg {
                    Some(Ok(Message::Text(raw))) => {
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else { continue };
                        if v["type"].as_str() != Some("MESSAGE") {
                            continue;
                        }
                        let topic = v["data"]["topic"].as_str().unwrap_or("");
                        let Some(inner_str) = v["data"]["message"].as_str() else { continue };
                        let Ok(inner) = serde_json::from_str::<serde_json::Value>(inner_str) else { continue };

                        if topic.starts_with("raid.") {
                            let rtype = inner["type"].as_str().unwrap_or("");
                            let raid = &inner["raid"];
                            match rtype {
                                "raid_update_v2" | "raid_go_v2" => {
                                    let target_login = raid["target_login"].as_str().unwrap_or("").to_string();
                                    if target_login.is_empty() {
                                        continue;
                                    }
                                    let info = RaidInfo {
                                        target_display_name: raid["target_display_name"]
                                            .as_str()
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or(&target_login)
                                            .to_string(),
                                        target_login,
                                        target_avatar_url: raid["target_profile_image"].as_str().unwrap_or("").to_string(),
                                        viewer_count: raid["viewer_count"].as_u64().unwrap_or(0),
                                        countdown_secs: raid["transition_jitter_seconds"].as_u64().unwrap_or(10) as u32,
                                    };
                                    if rtype == "raid_go_v2" {
                                        let _ = event_tx.send(ChatEvent::RaidGo(info));
                                    } else {
                                        let _ = event_tx.send(ChatEvent::RaidUpdate(info));
                                    }
                                }
                                "raid_cancel_v2" => {
                                    let _ = event_tx.send(ChatEvent::RaidCancel);
                                }
                                _ => {}
                            }
                        } else if topic.starts_with("predictions-channel-v1.") {
                            let ev = &inner["data"]["event"];
                            if let Some(id) = ev["id"].as_str() {
                                let status = ev["status"].as_str().unwrap_or("ACTIVE").to_uppercase();
                                let ends_at_ms = if status == "ACTIVE" {
                                    ev["created_at"]
                                        .as_str()
                                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                                        .and_then(|st| {
                                            let win = ev["prediction_window_seconds"].as_i64()?;
                                            Some((st.timestamp() + win) * 1000)
                                        })
                                } else {
                                    None
                                };
                                let outcomes: Vec<serde_json::Value> = ev["outcomes"]
                                    .as_array()
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|o| {
                                                Some(serde_json::json!({
                                                    "id": o["id"].as_str()?,
                                                    "title": o["title"].as_str().unwrap_or(""),
                                                    "color": o["color"].as_str().unwrap_or("BLUE"),
                                                    "total_points": o["total_points"].as_u64().unwrap_or(0),
                                                    "total_users": o["total_users"].as_u64().unwrap_or(0),
                                                }))
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                if !outcomes.is_empty() {
                                    let _ = event_tx.send(ChatEvent::PredictionUpdate(serde_json::json!({
                                        "id": id,
                                        "title": ev["title"].as_str().unwrap_or(""),
                                        "status": status,
                                        "ends_at_ms": ends_at_ms,
                                        "winning_outcome_id": ev["winning_outcome_id"].as_str(),
                                        "outcomes": outcomes,
                                    })));
                                }
                            }
                        } else if topic.starts_with("polls.") {
                            let ptype = inner["type"].as_str().unwrap_or("");
                            let p = &inner["data"]["poll"];
                            if let Some(id) = p["poll_id"].as_str().or_else(|| p["id"].as_str()) {
                                let status = p["status"].as_str().unwrap_or(if ptype == "POLL_COMPLETE" || ptype == "POLL_TERMINATE" || ptype == "POLL_ARCHIVE" { "COMPLETED" } else { "ACTIVE" }).to_uppercase();
                                let choices: Vec<serde_json::Value> = p["choices"]
                                    .as_array()
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(|c| {
                                                Some(serde_json::json!({
                                                    "id": c["choice_id"].as_str().or_else(|| c["id"].as_str())?,
                                                    "title": c["title"].as_str().unwrap_or(""),
                                                    "votes": c["votes"]["total"].as_u64().or_else(|| c["total_voters"].as_u64()).unwrap_or(0),
                                                }))
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                let total_votes = p["votes"]["total"]
                                    .as_u64()
                                    .unwrap_or_else(|| choices.iter().filter_map(|c| c["votes"].as_u64()).sum());
                                let ends_at_ms = p["started_at"]
                                    .as_str()
                                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                                    .and_then(|st| {
                                        let dur = p["duration_seconds"].as_i64()?;
                                        Some((st.timestamp() + dur) * 1000)
                                    });
                                let _ = event_tx.send(ChatEvent::PollUpdate(serde_json::json!({
                                    "id": id,
                                    "title": p["title"].as_str().unwrap_or(""),
                                    "status": status,
                                    "total_votes": total_votes,
                                    "ends_at_ms": ends_at_ms,
                                    "points_cost": p["tokens"]["bits"].as_i64().unwrap_or(0),
                                    "choices": choices,
                                })));
                            }
                        } else if topic.starts_with("pinned-chat-updates-v1.") {
                            let ptype = inner["type"].as_str().unwrap_or("");
                            if ptype == "unpin-message" {
                                let _ = event_tx.send(ChatEvent::PinnedChatUpdate(None));
                            } else if ptype == "pin-message" || ptype == "update-message" {
                                let d = &inner["data"];
                                let id = d["id"].as_str().unwrap_or("");
                                let mut raw_text = String::new();
                                let mut twitch_emotes: Vec<serde_json::Value> = Vec::new();
                                if let Some(frags) = d["message"]["content"]["fragments"].as_array() {
                                    let mut char_pos = 0usize;
                                    for f in frags {
                                        let ft = f["text"].as_str().unwrap_or("");
                                        if ft.is_empty() {
                                            continue;
                                        }
                                        let len = ft.chars().count();
                                        let eid = f["content"]["emote_id"]
                                            .as_str()
                                            .or_else(|| f["content"]["id"].as_str())
                                            .or_else(|| f["emote"]["emoteID"].as_str())
                                            .filter(|s| !s.is_empty());
                                        if let Some(eid) = eid {
                                            twitch_emotes.push(serde_json::json!({
                                                "id": eid,
                                                "start": char_pos,
                                                "end": char_pos + len.saturating_sub(1),
                                            }));
                                        }
                                        raw_text.push_str(ft);
                                        char_pos += len;
                                    }
                                }
                                if raw_text.trim().is_empty() {
                                    raw_text = d["message"]["content"]["text"].as_str().unwrap_or("").to_string();
                                    twitch_emotes.clear();
                                }
                                let lead_trim = raw_text.chars().take_while(|c| c.is_whitespace()).count();
                                let text = raw_text.trim();
                                if !id.is_empty() && !text.is_empty() {
                                    let text_len = text.chars().count();
                                    let shifted_emotes: Vec<serde_json::Value> = twitch_emotes
                                        .into_iter()
                                        .filter_map(|mut e| {
                                            let s = e["start"].as_u64()? as usize;
                                            let en = e["end"].as_u64()? as usize;
                                            if en < lead_trim {
                                                return None;
                                            }
                                            let ns = s.saturating_sub(lead_trim);
                                            let ne = en.saturating_sub(lead_trim);
                                            if ns >= text_len || ne >= text_len {
                                                return None;
                                            }
                                            e["start"] = serde_json::json!(ns);
                                            e["end"] = serde_json::json!(ne);
                                            Some(e)
                                        })
                                        .collect();
                                    let sender = d["message"]["sender"]["display_name"]
                                        .as_str()
                                        .or_else(|| d["message"]["sender"]["login"].as_str())
                                        .unwrap_or("Chat");
                                    let sender_color = d["message"]["sender"]["chat_color"].as_str();
                                    let pinned_by = d["pinned_by"]["display_name"]
                                        .as_str()
                                        .or_else(|| d["pinned_by"]["login"].as_str())
                                        .unwrap_or("");
                                    let _ = event_tx.send(ChatEvent::PinnedChatUpdate(Some(serde_json::json!({
                                        "id": id,
                                        "sender": sender,
                                        "sender_color": sender_color,
                                        "pinned_by": pinned_by,
                                        "text": text,
                                        "twitch_emotes": shifted_emotes,
                                    }))));
                                }
                            }
                        } else if topic.starts_with("hype-train-events-v1.") {
                            let htype = inner["type"].as_str().unwrap_or("");
                            if htype == "hype-train-cooldown-expiration" {
                                let _ = event_tx.send(ChatEvent::HypeTrainUpdate(None));
                            } else if htype == "hype-train-end" {
                                let d = &inner["data"];
                                let id = d["id"].as_str().unwrap_or("ht").to_string();
                                let level = d["progress"]["level"]["value"]
                                    .as_u64()
                                    .or_else(|| d["ending_level"].as_u64())
                                    .or_else(|| d["level"].as_u64())
                                    .unwrap_or(0) as u32;
                                let is_golden = d["is_golden_kappa_train"].as_bool().unwrap_or(false)
                                    || d["config"]["is_golden_kappa_train"].as_bool().unwrap_or(false);
                                let is_treasure = d["is_treasure_train"].as_bool().unwrap_or(false)
                                    || d["config"]["is_treasure_train"].as_bool().unwrap_or(false);
                                let _ = event_tx.send(ChatEvent::HypeTrainUpdate(Some(serde_json::json!({
                                    "id": id,
                                    "ended": true,
                                    "level": level,
                                    "ended_at_ms": chrono::Utc::now().timestamp_millis(),
                                    "is_golden": is_golden,
                                    "is_treasure": is_treasure,
                                }))));
                            } else if htype == "hype-train-start"
                                || htype == "hype-train-progression"
                                || htype == "hype-train-level-up"
                            {
                                let d = &inner["data"];
                                let prog = &d["progress"];
                                let level = prog["level"]["value"]
                                    .as_u64()
                                    .or_else(|| d["level"].as_u64())
                                    .unwrap_or(0) as u32;
                                if level > 0 {
                                    // `prog["goal"]` is the real current-level goal matching `prog["value"]` (not cumulative `level.goal`!)
                                    let goal = prog["goal"]
                                        .as_u64()
                                        .filter(|&g| g > 0)
                                        .or_else(|| prog["level"]["goal"].as_u64().filter(|&g| g > 0))
                                        .unwrap_or(100);
                                    let cur_prog = prog["value"]
                                        .as_u64()
                                        .or_else(|| prog["progression"].as_u64())
                                        .or_else(|| prog["total"].as_u64())
                                        .unwrap_or(0);
                                    let expires_at_ms = d["expires_at"]
                                        .as_i64()
                                        .map(|n| if n < 10_000_000_000 { n * 1000 } else { n })
                                        .or_else(|| {
                                            d["expires_at"]
                                                .as_str()
                                                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                                                .map(|dt| dt.timestamp_millis())
                                        });
                                    let remaining_secs = expires_at_ms
                                        .map(|ms| ((ms - chrono::Utc::now().timestamp_millis()) / 1000).max(0) as u64)
                                        .unwrap_or(0);
                                    let id = d["id"].as_str().unwrap_or("ht").to_string();
                                    let is_golden = d["is_golden_kappa_train"].as_bool().unwrap_or(false)
                                        || d["config"]["is_golden_kappa_train"].as_bool().unwrap_or(false);
                                    let is_treasure = d["is_treasure_train"].as_bool().unwrap_or(false)
                                        || d["config"]["is_treasure_train"].as_bool().unwrap_or(false);
                                    let _ = event_tx.send(ChatEvent::HypeTrainUpdate(Some(serde_json::json!({
                                        "id": id,
                                        "level": level,
                                        "progress": cur_prog,
                                        "goal": goal,
                                        "expires_at_ms": expires_at_ms,
                                        "remaining_secs": remaining_secs,
                                        "is_golden": is_golden,
                                        "is_treasure": is_treasure,
                                    }))));
                                }
                            }
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }
}

fn shared_chat_http() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(6))
            .pool_max_idle_per_host(6)
            .build()
            .expect("xtra-chat HTTP client")
    })
}

async fn fetch_recent_messages(channel: &str, limit: usize) -> Result<Vec<ChatMessage>> {
    let url = format!("https://recent-messages.robotty.de/api/v2/recent-messages/{channel}?limit={limit}");
    let val: serde_json::Value = shared_chat_http()
        .get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?
        .json()
        .await?;
    let mut out = Vec::new();
    if let Some(arr) = val["messages"].as_array() {
        for raw in arr {
            if let Some(line) = raw.as_str() {
                if let Some(mut m) = parse_irc_line(line) {
                    m.is_historical = true;
                    out.push(m);
                }
            }
        }
    }
    Ok(out)
}

pub async fn fetch_third_party_emotes(
    channel_id: &str,
    channel_login: &str,
    oauth_token: Option<&str>,
    client_id: Option<&str>,
    user_id: Option<&str>,
) -> Result<HashMap<String, ThirdPartyEmote>> {
    let client = shared_chat_http();
    let mut map = HashMap::new();
    let mut owned_twitch_codes = std::collections::HashSet::<String>::new();
    let mut seq: u32 = 0;
    fn next_ord(seq: &mut u32) -> u32 {
        *seq = seq.saturating_add(1);
        *seq
    }

    // Classic Global Twitch Emotes fallback (usable by everyone even when logged out)
    const TWITCH_GLOBALS: &[(&str, &str)] = &[
        ("Kappa", "25"), ("PogChamp", "305954156"), ("LUL", "425618"), ("BibleThump", "86"),
        ("Kreygasm", "41"), ("ResidentSleeper", "245"), ("4Head", "354"), ("NotLikeThis", "58765"),
        ("WutFace", "28087"), ("DansGame", "33"), ("FailFish", "360"), ("PJSalt", "36"),
        ("Keepo", "1902"), ("KappaPride", "55338"), ("HeyGuys", "30259"), ("VoHiYo", "81274"),
        ("SeemsGood", "64138"), ("CorgiDerp", "49106"), ("BrokeBack", "4057"), ("SMOrc", "52"),
        ("SwiftRage", "34"), ("TriHard", "120232"), ("cmonBruh", "84608"), ("CoolStoryBob", "123171"),
        ("Jebaited", "114836"), ("GivePLZ", "112291"), ("TakeNRG", "112292"), ("bleedPurple", "62835"),
        ("PowerUpL", "425688"), ("PowerUpR", "425671"), ("LULW", "425618"), ("TwitchUnity", "196892"),
        ("VirtualHug", "301696583"), ("GlitchCat", "304486301"), ("GlitchLit", "304489128"),
        ("DinoDance", "307827313"), ("StinkyCheese", "90076"), ("TBC", "305954156"),
    ];
    for &(code, id) in TWITCH_GLOBALS {
        owned_twitch_codes.insert(code.to_string());
        let ord = next_ord(&mut seq);
        map.entry(code.to_string()).or_insert(ThirdPartyEmote {
            code: code.to_string(),
            provider: "Twitch".into(),
            scope: "global".into(),
            url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
            animated: false,
            zero_width: false,
            locked: false,
            order: ord,
            author: None,
            hd_url: Some(format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/3.0")),
        });
    }

    let ch_lower = channel_login.trim().to_lowercase();
    let ch_id_clean = channel_id.trim();
    let matched_cid = client_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(TWITCH_WEB_CLIENT_ID);
    let mut gql_user_sets_loaded = false;

    // 1) Load the logged-in user's ACTUALLY UNLOCKED Twitch emote sets via GQL using the token's MATCHING Client-ID
    //    (fixes code_token being rejected when paired with the hardcoded web Client-ID!)
    //    - set "0" / GLOBALS / SMILIES -> scope "global"
    //    - owned on current channel -> scope "channel"
    //    - TWO_FACTOR, LIMITED_TIME, HYPE_TRAIN, other-channel subs -> scope "unlocked"
    if let Some(tok) = oauth_token.filter(|s| !s.is_empty()) {
        let user_em_body = serde_json::json!({
            "query": "query { currentUser { emoteSets { id owner { login } emotes { id token assetType type } } } }"
        });
        let mut candidate_cids = vec![matched_cid];
        if matched_cid != TWITCH_DEVICE_AUTH_CLIENT_ID {
            candidate_cids.push(TWITCH_DEVICE_AUTH_CLIENT_ID);
        }
        if matched_cid != TWITCH_WEB_CLIENT_ID {
            candidate_cids.push(TWITCH_WEB_CLIENT_ID);
        }
        for cid in candidate_cids {
            if let Ok(resp) = client
                .post("https://gql.twitch.tv/gql")
                .header("Client-ID", cid)
                .header("Authorization", format!("OAuth {tok}"))
                .json(&user_em_body)
                .send()
                .await
            {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(sets) = val["data"]["currentUser"]["emoteSets"].as_array() {
                        if !sets.is_empty() {
                            gql_user_sets_loaded = true;
                            for s in sets {
                                let set_id = s["id"].as_str().unwrap_or("");
                                let owner_login = s["owner"]["login"]
                                    .as_str()
                                    .unwrap_or("")
                                    .to_lowercase();
                                let is_global_set = set_id == "0";
                                let is_this_channel = !ch_lower.is_empty() && owner_login == ch_lower;
                                if let Some(ems) = s["emotes"].as_array() {
                                    for e in ems {
                                        let (Some(id), Some(token)) = (e["id"].as_str(), e["token"].as_str()) else { continue };
                                        owned_twitch_codes.insert(token.to_string());
                                        let anim = e["assetType"].as_str().map(|a| a.eq_ignore_ascii_case("ANIMATED")).unwrap_or(false);
                                        let etype = e["type"].as_str().unwrap_or("");
                                        let scope = if is_this_channel {
                                            "channel"
                                        } else if is_global_set
                                            || etype.eq_ignore_ascii_case("GLOBALS")
                                            || etype.eq_ignore_ascii_case("SMILIES")
                                        {
                                            "global"
                                        } else {
                                            "unlocked"
                                        };
                                        let ord = next_ord(&mut seq);
                                        map.insert(
                                            token.to_string(),
                                            ThirdPartyEmote {
                                                code: token.to_string(),
                                                provider: "Twitch".into(),
                                                scope: scope.into(),
                                                url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                                                animated: anim,
                                                zero_width: false,
                                                locked: false,
                                                order: ord,
                                                author: if owner_login.is_empty() { None } else { Some(owner_login.clone()) },
                                                hd_url: Some(format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/3.0")),
                                            },
                                        );
                                    }
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }

        // 2) Official Twitch Helix fallback (`/helix/chat/emotes/user`) — loads ALL user unlocked emotes
        //    (other-channel subs, follower, bits, hype train, globals) with pagination if GQL didn't return them!
        if !gql_user_sets_loaded {
            if let Some(uid) = user_id.map(str::trim).filter(|s| !s.is_empty()) {
                let mut cursor: Option<String> = None;
                for _page in 0..10 {
                    let mut url = format!("https://api.twitch.tv/helix/chat/emotes/user?user_id={uid}");
                    if !ch_id_clean.is_empty() {
                        url.push_str(&format!("&broadcaster_id={ch_id_clean}"));
                    }
                    if let Some(ref c) = cursor {
                        url.push_str(&format!("&after={c}"));
                    }
                    let Ok(resp) = client
                        .get(&url)
                        .header("Client-Id", matched_cid)
                        .header("Authorization", format!("Bearer {tok}"))
                        .send()
                        .await
                    else {
                        break;
                    };
                    if !resp.status().is_success() {
                        break;
                    }
                    let Ok(val) = resp.json::<serde_json::Value>().await else {
                        break;
                    };
                    let added = ingest_helix_user_emotes(
                        &mut map,
                        &mut owned_twitch_codes,
                        &val["data"],
                        ch_id_clean,
                        &mut seq,
                    );
                    if added == 0 {
                        break;
                    }
                    cursor = val["pagination"]["cursor"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if cursor.is_none() {
                        break;
                    }
                }
            }
        }
    }

    // 3) Full Twitch Global emote set fallback (set "0") when logged out or if only the 38 hardcoded globals loaded
    if owned_twitch_codes.len() <= TWITCH_GLOBALS.len() {
        let glob_body = serde_json::json!({
            "query": "query { emoteSet(id: \"0\") { emotes { id token assetType type } } }"
        });
        if let Ok(resp) = client
            .post("https://gql.twitch.tv/gql")
            .header("Client-ID", TWITCH_WEB_CLIENT_ID)
            .json(&glob_body)
            .send()
            .await
        {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                if let Some(ems) = val["data"]["emoteSet"]["emotes"].as_array() {
                    for e in ems {
                        let (Some(id), Some(token)) = (e["id"].as_str(), e["token"].as_str()) else { continue };
                        owned_twitch_codes.insert(token.to_string());
                        let anim = e["assetType"].as_str().map(|a| a.eq_ignore_ascii_case("ANIMATED")).unwrap_or(false);
                        let ord = next_ord(&mut seq);
                        map.entry(token.to_string()).or_insert(ThirdPartyEmote {
                            code: token.to_string(),
                            provider: "Twitch".into(),
                            scope: "global".into(),
                            url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                            animated: anim,
                            zero_width: false,
                            locked: false,
                            order: ord,
                            author: None,
                            hd_url: Some(format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/3.0")),
                        });
                    }
                }
            }
        }
    }

    // 4) Channel native Twitch emotes (Follower emotes + Sub emotes) via GQL (with matching Client-ID + unauth fallback)
    if !ch_lower.is_empty() {
        let gql_body = serde_json::json!({
            "query": "query($login:String!){user(login:$login){self{follower{followedAt}} channel{localEmoteSets{id emotes{id token assetType type}}} subscriptionProducts{emotes{id token assetType}}}}",
            "variables": { "login": ch_lower }
        });
        let mut user_val = serde_json::Value::Null;
        if let Some(tok) = oauth_token.filter(|s| !s.is_empty()) {
            if let Ok(resp) = client
                .post("https://gql.twitch.tv/gql")
                .header("Client-ID", matched_cid)
                .header("Authorization", format!("OAuth {tok}"))
                .json(&gql_body)
                .send()
                .await
            {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if !val["data"]["user"].is_null() {
                        user_val = val["data"]["user"].clone();
                    }
                }
            }
        }
        if user_val.is_null() {
            if let Ok(resp) = client
                .post("https://gql.twitch.tv/gql")
                .header("Client-ID", TWITCH_WEB_CLIENT_ID)
                .json(&gql_body)
                .send()
                .await
            {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    user_val = val["data"]["user"].clone();
                }
            }
        }
        if !user_val.is_null() {
            let user_obj = &user_val;
            let is_follower = !user_obj["self"]["follower"].is_null();

            // 1) Follower / local channel emotes FIRST (unlocked if following!)
            if let Some(local_sets) = user_obj["channel"]["localEmoteSets"].as_array() {
                for ls in local_sets {
                    if let Some(ems) = ls["emotes"].as_array() {
                        for e in ems {
                            let (Some(id), Some(token)) = (e["id"].as_str(), e["token"].as_str()) else { continue };
                            let anim = e["assetType"].as_str().map(|a| a.eq_ignore_ascii_case("ANIMATED")).unwrap_or(false);
                            let etype = e["type"].as_str().unwrap_or("");
                            let is_unlocked = owned_twitch_codes.contains(token)
                                || (is_follower && etype.eq_ignore_ascii_case("FOLLOWER"));
                            if is_unlocked {
                                owned_twitch_codes.insert(token.to_string());
                            }
                            let ord = next_ord(&mut seq);
                            map.insert(
                                token.to_string(),
                                ThirdPartyEmote {
                                    code: token.to_string(),
                                    provider: "Twitch".into(),
                                    scope: "channel".into(),
                                    url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                                    animated: anim,
                                    zero_width: false,
                                    locked: !is_unlocked,
                                    order: ord,
                                    author: Some(ch_lower.clone()),
                                    hd_url: Some(format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/3.0")),
                                },
                            );
                        }
                    }
                }
            }

            // 2) Subscriber emotes (unlocked if owned, else marked locked)
            if let Some(prods) = user_obj["subscriptionProducts"].as_array() {
                for p in prods {
                    if let Some(ems) = p["emotes"].as_array() {
                        for e in ems {
                            let Some(id) = e["id"].as_str() else { continue };
                            let Some(token) = e["token"].as_str() else { continue };
                            let anim = e["assetType"].as_str().map(|a| a.eq_ignore_ascii_case("ANIMATED")).unwrap_or(false);
                            let is_locked = !owned_twitch_codes.contains(token);
                            let ord = next_ord(&mut seq);
                            map.insert(
                                token.to_string(),
                                ThirdPartyEmote {
                                    code: token.to_string(),
                                    provider: "Twitch".into(),
                                    scope: "channel".into(),
                                    url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                                    animated: anim,
                                    zero_width: false,
                                    locked: is_locked,
                                    order: ord,
                                    author: Some(ch_lower.clone()),
                                    hd_url: Some(format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/3.0")),
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    // 7TV Global emotes
    if let Ok(resp) = client.get("https://7tv.io/v3/emote-sets/global").send().await {
        if let Ok(val) = resp.json::<serde_json::Value>().await {
            ingest_7tv_array(&mut map, &val["emotes"], "global", &mut seq);
        }
    }

    // BTTV Global emotes (in exact BetterTTV API order!)
    if let Ok(resp) = client.get("https://api.betterttv.net/3/cached/emotes/global").send().await {
        if let Ok(val) = resp.json::<serde_json::Value>().await {
            if let Some(arr) = val.as_array() {
                for e in arr {
                    let Some(code) = e["code"].as_str() else { continue };
                    let Some(id) = e["id"].as_str() else { continue };
                    let animated = e["animated"].as_bool().unwrap_or(false);
                    let author = e["user"]["displayName"]
                        .as_str()
                        .or_else(|| e["user"]["name"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    let ord = next_ord(&mut seq);
                    map.entry(code.to_string()).or_insert(ThirdPartyEmote {
                        code: code.to_string(),
                        provider: "BTTV".into(),
                        scope: "global".into(),
                        url: format!("https://cdn.betterttv.net/emote/{id}/2x.webp"),
                        animated,
                        zero_width: false,
                        locked: false,
                        order: ord,
                        author,
                        hd_url: Some(format!("https://cdn.betterttv.net/emote/{id}/3x.webp")),
                    });
                }
            }
        }
    }

    // FFZ Global emotes
    if let Ok(resp) = client.get("https://api.frankerfacez.com/v1/set/global").send().await {
        if let Ok(val) = resp.json::<serde_json::Value>().await {
            ingest_ffz_sets(&mut map, &val["sets"], "global", &mut seq);
        }
    }

    if !channel_id.is_empty() {
        // 7TV Channel emotes (takes priority over globals)
        let stv_url = format!("https://7tv.io/v3/users/twitch/{channel_id}");
        if let Ok(resp) = client.get(&stv_url).send().await {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                ingest_7tv_array(&mut map, &val["emote_set"]["emotes"], "channel", &mut seq);
            }
        }

        // BTTV Channel + Shared emotes
        let bttv_url = format!("https://api.betterttv.net/3/cached/users/twitch/{channel_id}");
        if let Ok(resp) = client.get(&bttv_url).send().await {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                for key in ["channelEmotes", "sharedEmotes"] {
                    if let Some(arr) = val[key].as_array() {
                        for e in arr {
                            let Some(code) = e["code"].as_str() else { continue };
                            let Some(id) = e["id"].as_str() else { continue };
                            let animated = e["animated"].as_bool().unwrap_or(false);
                            let author = e["user"]["displayName"]
                                .as_str()
                                .or_else(|| e["user"]["name"].as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(String::from);
                            let ord = next_ord(&mut seq);
                            map.insert(
                                code.to_string(),
                                ThirdPartyEmote {
                                    code: code.to_string(),
                                    provider: "BTTV".into(),
                                    scope: "channel".into(),
                                    url: format!("https://cdn.betterttv.net/emote/{id}/2x.webp"),
                                    animated,
                                    zero_width: false,
                                    locked: false,
                                    order: ord,
                                    author,
                                    hd_url: Some(format!("https://cdn.betterttv.net/emote/{id}/3x.webp")),
                                },
                            );
                        }
                    }
                }
            }
        }

        // FFZ Channel emotes
        let ffz_url = format!("https://api.frankerfacez.com/v1/room/id/{channel_id}");
        if let Ok(resp) = client.get(&ffz_url).send().await {
            if let Ok(val) = resp.json::<serde_json::Value>().await {
                ingest_ffz_sets(&mut map, &val["sets"], "channel", &mut seq);
            }
        }
    }

    Ok(map)
}

fn ingest_helix_user_emotes(
    map: &mut HashMap<String, ThirdPartyEmote>,
    owned: &mut std::collections::HashSet<String>,
    val: &serde_json::Value,
    channel_id: &str,
    seq: &mut u32,
) -> usize {
    let Some(arr) = val.as_array() else { return 0 };
    let mut added = 0usize;
    for e in arr {
        let (Some(id), Some(name)) = (e["id"].as_str(), e["name"].as_str()) else {
            continue;
        };
        let etype = e["emote_type"].as_str().unwrap_or("");
        let set_id = e["emote_set_id"].as_str().unwrap_or("");
        let owner_id = e["owner_id"].as_str().unwrap_or("");
        let anim = e["format"]
            .as_array()
            .map(|a| a.iter().any(|f| f.as_str().map(|s| s.eq_ignore_ascii_case("animated")).unwrap_or(false)))
            .unwrap_or(false);
        let scope = if !channel_id.is_empty() && owner_id == channel_id {
            "channel"
        } else if set_id == "0"
            || etype.eq_ignore_ascii_case("globals")
            || etype.eq_ignore_ascii_case("smilies")
        {
            "global"
        } else {
            "unlocked"
        };
        owned.insert(name.to_string());
        *seq = seq.saturating_add(1);
        map.insert(
            name.to_string(),
            ThirdPartyEmote {
                code: name.to_string(),
                provider: "Twitch".into(),
                scope: scope.into(),
                url: format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0"),
                animated: anim,
                zero_width: false,
                locked: false,
                order: *seq,
                author: None,
                hd_url: Some(format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/3.0")),
            },
        );
        added += 1;
    }
    added
}

fn ingest_ffz_sets(map: &mut HashMap<String, ThirdPartyEmote>, val: &serde_json::Value, scope: &str, seq: &mut u32) {
    let Some(sets) = val.as_object() else { return };
    for (_, set) in sets {
        if let Some(arr) = set["emoticons"].as_array() {
            for e in arr {
                let Some(code) = e["name"].as_str() else { continue };
                let url = e["urls"]["2"]
                    .as_str()
                    .or_else(|| e["urls"]["1"].as_str())
                    .unwrap_or("");
                if url.is_empty() {
                    continue;
                }
                let full_url = if url.starts_with("//") {
                    format!("https:{url}")
                } else {
                    url.to_string()
                };
                let hd_raw = e["urls"]["4"].as_str().unwrap_or("");
                let hd_url = if !hd_raw.is_empty() {
                    Some(if hd_raw.starts_with("//") {
                        format!("https:{hd_raw}")
                    } else {
                        hd_raw.to_string()
                    })
                } else {
                    None
                };
                let author = e["owner"]["display_name"]
                    .as_str()
                    .or_else(|| e["owner"]["name"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                *seq = seq.saturating_add(1);
                map.insert(
                    code.to_string(),
                    ThirdPartyEmote {
                        code: code.to_string(),
                        provider: "FFZ".into(),
                        scope: scope.into(),
                        url: full_url,
                        animated: false,
                        zero_width: false,
                        locked: false,
                        order: *seq,
                        author,
                        hd_url,
                    },
                );
            }
        }
    }
}

fn ingest_7tv_array(map: &mut HashMap<String, ThirdPartyEmote>, val: &serde_json::Value, scope: &str, seq: &mut u32) {
    let Some(emotes) = val.as_array() else { return };
    for e in emotes {
        let Some(name) = e["name"].as_str() else { continue };
        let Some(id) = e["id"].as_str() else { continue };
        let animated = e["data"]["animated"].as_bool().unwrap_or(false);
        let flags = e["flags"].as_u64().unwrap_or(0);
        let author = e["data"]["owner"]["display_name"]
            .as_str()
            .or_else(|| e["data"]["owner"]["username"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        *seq = seq.saturating_add(1);
        map.insert(
            name.to_string(),
            ThirdPartyEmote {
                code: name.to_string(),
                provider: "7TV".into(),
                scope: scope.into(),
                url: format!("https://cdn.7tv.app/emote/{id}/2x.webp"),
                animated,
                zero_width: (flags & 1) != 0,
                locked: false,
                order: *seq,
                author,
                hd_url: Some(format!("https://cdn.7tv.app/emote/{id}/4x.webp")),
            },
        );
    }
}

/// Parses IRC `CLEARMSG` (single message deleted) and `CLEARCHAT` (user timed out / banned / chat cleared).
pub fn parse_irc_moderation(line: &str) -> Option<ChatEvent> {
    let mut rest = line;
    let mut tags: HashMap<&str, &str> = HashMap::new();
    if let Some(after_at) = rest.strip_prefix('@') {
        let (tag_part, remaining) = after_at.split_once(' ')?;
        for kv in tag_part.split(';') {
            if let Some((k, v)) = kv.split_once('=') {
                tags.insert(k, v);
            }
        }
        rest = remaining;
    }
    if rest.contains(" CLEARMSG #") {
        let target_id = tags.get("target-msg-id").copied().unwrap_or("");
        if !target_id.is_empty() {
            let login = tags
                .get("login")
                .copied()
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty());
            return Some(ChatEvent::DeleteMessage(DeleteMessageInfo {
                msg_id: target_id.to_string(),
                login,
            }));
        }
    } else if rest.contains(" CLEARCHAT #") {
        if let Some((_, tail)) = rest.split_once(" CLEARCHAT #") {
            if let Some((_, user)) = tail.split_once(" :") {
                let u = user.trim().to_lowercase();
                if !u.is_empty() {
                    let duration_secs = tags
                        .get("ban-duration")
                        .copied()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .filter(|&d| d > 0);
                    return Some(ChatEvent::ClearUser(ClearUserInfo {
                        login: u,
                        duration_secs,
                    }));
                }
            } else {
                return Some(ChatEvent::ClearChatAll);
            }
        }
    }
    None
}

pub async fn fetch_twitch_badges(channel_login: &str) -> Result<HashMap<String, BadgeAsset>> {
    let client = shared_chat_http();
    let gql_body = serde_json::json!({
        "query": "query($login:String!){badges{setID version title imageURL(size:DOUBLE)} user(login:$login){broadcastBadges{setID version title imageURL(size:DOUBLE)}}}",
        "variables": { "login": channel_login.trim().to_lowercase() }
    });
    let resp = client
        .post("https://gql.twitch.tv/gql")
        .header("Client-ID", "kimne78kx3ncx6brgo4mv6wki5h1ko")
        .json(&gql_body)
        .send()
        .await?;
    let val: serde_json::Value = resp.json().await?;
    let mut map = HashMap::new();
    if let Some(arr) = val["data"]["badges"].as_array() {
        for b in arr {
            let (Some(set_id), Some(ver), Some(url)) = (
                b["setID"].as_str(),
                b["version"].as_str(),
                b["imageURL"].as_str(),
            ) else {
                continue;
            };
            map.insert(
                format!("{set_id}/{ver}"),
                BadgeAsset {
                    image_url: url.to_string(),
                    title: b["title"].as_str().unwrap_or(set_id).to_string(),
                },
            );
        }
    }
    if let Some(arr) = val["data"]["user"]["broadcastBadges"].as_array() {
        for b in arr {
            let (Some(set_id), Some(ver), Some(url)) = (
                b["setID"].as_str(),
                b["version"].as_str(),
                b["imageURL"].as_str(),
            ) else {
                continue;
            };
            map.insert(
                format!("{set_id}/{ver}"),
                BadgeAsset {
                    image_url: url.to_string(),
                    title: b["title"].as_str().unwrap_or(set_id).to_string(),
                },
            );
        }
    }
    Ok(map)
}

fn default_cheermote_color(bits: u32) -> &'static str {
    if bits >= 100_000 {
        "#f3a71a"
    } else if bits >= 10_000 {
        "#f43021"
    } else if bits >= 5_000 {
        "#0099fe"
    } else if bits >= 1_000 {
        "#1db2a5"
    } else if bits >= 100 {
        "#9c3ee8"
    } else {
        "#979797"
    }
}

fn resolve_cheermote_tier_color(bits: u32, palette: &[(u32, String)]) -> String {
    let mut best: Option<&str> = None;
    for (threshold, color) in palette {
        if *threshold <= bits {
            best = Some(color.as_str());
        } else {
            break;
        }
    }
    best.map(str::to_string)
        .unwrap_or_else(|| default_cheermote_color(bits).to_string())
}

fn expand_cheermote_url(template: &str, prefix_lower: &str, tier_bits: u32, scale: &str) -> String {
    template
        .replace("PREFIX", prefix_lower)
        .replace("BACKGROUND", "dark")
        .replace("ANIMATION", "animated")
        .replace("TIER", &tier_bits.to_string())
        .replace("SCALE", scale)
        .replace("EXTENSION", "gif")
}

fn builtin_default_cheer_asset() -> CheermoteAsset {
    const TPL: &str = "https://d3aqoihi2n8ty8.cloudfront.net/actions/PREFIX/BACKGROUND/ANIMATION/TIER/SCALE.EXTENSION";
    let tiers = [1u32, 100, 1_000, 5_000, 10_000, 100_000]
        .into_iter()
        .map(|bits| CheermoteTier {
            min_bits: bits,
            color: default_cheermote_color(bits).to_string(),
            image_url: expand_cheermote_url(TPL, "cheer", bits, "2"),
            hd_url: expand_cheermote_url(TPL, "cheer", bits, "4"),
        })
        .collect();
    CheermoteAsset {
        prefix: "Cheer".to_string(),
        scope: "global".to_string(),
        tiers,
    }
}

pub fn parse_twitch_cheermotes_gql(val: &serde_json::Value) -> HashMap<String, CheermoteAsset> {
    let mut palette: Vec<(u32, String)> = Vec::new();
    if let Some(colors) = val["data"]["cheerConfig"]["displayConfig"]["colors"].as_array() {
        for c in colors {
            let Some(bits) = c["bits"].as_u64().map(|v| v as u32) else {
                continue;
            };
            let Some(col) = c["color"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            palette.push((bits, col.to_string()));
        }
        palette.sort_by_key(|(b, _)| *b);
    }

    let mut map: HashMap<String, CheermoteAsset> = HashMap::new();

    let ingest_groups = |groups: &serde_json::Value,
                         default_scope: &str,
                         out: &mut HashMap<String, CheermoteAsset>| {
        let Some(arr) = groups.as_array() else {
            return;
        };
        for g in arr {
            let Some(tpl) = g["templateURL"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(nodes) = g["nodes"].as_array() else {
                continue;
            };
            for node in nodes {
                let Some(prefix) = node["prefix"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let prefix_lower = prefix.to_lowercase();
                let scope = match node["type"].as_str() {
                    Some("CUSTOM") => "channel",
                    _ => default_scope,
                };
                let mut tiers: Vec<CheermoteTier> = Vec::new();
                if let Some(t_arr) = node["tiers"].as_array() {
                    for t in t_arr {
                        let Some(bits) = t["bits"].as_u64().map(|v| v as u32) else {
                            continue;
                        };
                        if bits == 0 {
                            continue;
                        }
                        tiers.push(CheermoteTier {
                            min_bits: bits,
                            color: resolve_cheermote_tier_color(bits, &palette),
                            image_url: expand_cheermote_url(tpl, &prefix_lower, bits, "2"),
                            hd_url: expand_cheermote_url(tpl, &prefix_lower, bits, "4"),
                        });
                    }
                }
                if tiers.is_empty() {
                    continue;
                }
                tiers.sort_by_key(|t| t.min_bits);
                out.insert(
                    prefix_lower,
                    CheermoteAsset {
                        prefix: prefix.to_string(),
                        scope: scope.to_string(),
                        tiers,
                    },
                );
            }
        }
    };

    ingest_groups(&val["data"]["cheerConfig"]["groups"], "global", &mut map);
    ingest_groups(
        &val["data"]["user"]["cheer"]["cheerGroups"],
        "global",
        &mut map,
    );

    map.entry("cheer".to_string())
        .or_insert_with(builtin_default_cheer_asset);
    map
}

pub async fn fetch_twitch_cheermotes(channel_login: &str) -> Result<HashMap<String, CheermoteAsset>> {
    let client = shared_chat_http();
    let gql_body = serde_json::json!({
        "query": "query($login:String!){cheerConfig{displayConfig{colors{bits color}} groups{templateURL nodes{prefix type tiers{bits}}}} user(login:$login){cheer{cheerGroups{templateURL nodes{prefix type tiers{bits}}}}}}",
        "variables": { "login": channel_login.trim().to_lowercase() }
    });
    let resp = client
        .post("https://gql.twitch.tv/gql")
        .header("Client-ID", "kimne78kx3ncx6brgo4mv6wki5h1ko")
        .json(&gql_body)
        .send()
        .await?;
    let val: serde_json::Value = resp.json().await?;
    Ok(parse_twitch_cheermotes_gql(&val))
}

fn unescape_irc_tag(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some(':') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some('r') => {}
                Some('n') => out.push(' '),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn apply_irc_roomstate(line: &str, state: &mut RoomStateInfo) -> bool {
    if !line.contains(" ROOMSTATE #") {
        return false;
    }
    let Some(after_at) = line.strip_prefix('@') else {
        return false;
    };
    let Some((tag_part, _)) = after_at.split_once(' ') else {
        return false;
    };
    for kv in tag_part.split(';') {
        if let Some((k, v)) = kv.split_once('=') {
            match k {
                "followers-only" => {
                    if let Ok(n) = v.parse::<i32>() {
                        state.followers_only = n;
                    }
                }
                "slow" => {
                    if let Ok(n) = v.parse::<u32>() {
                        state.slow = n;
                    }
                }
                "subs-only" => state.subs_only = v == "1",
                "emote-only" => state.emote_only = v == "1",
                "r9k" => state.r9k = v == "1",
                _ => {}
            }
        }
    }
    true
}

fn parse_irc_userstate(line: &str) -> Option<UserStateInfo> {
    if !line.contains(" USERSTATE #") {
        return None;
    }
    let after_at = line.strip_prefix('@')?;
    let (tag_part, _) = after_at.split_once(' ')?;
    let mut info = UserStateInfo::default();
    for kv in tag_part.split(';') {
        if let Some((k, v)) = kv.split_once('=') {
            match k {
                "subscriber" => {
                    if v == "1" {
                        info.is_subscriber = true;
                    }
                }
                "mod" => {
                    if v == "1" {
                        info.is_mod = true;
                    }
                }
                "display-name" => {
                    let clean = v.trim();
                    if !clean.is_empty() {
                        info.display_name = Some(clean.to_string());
                    }
                }
                "color" => {
                    if let Some(raw) = parse_hex_color(v) {
                        info.raw_color_rgb = Some(raw);
                        info.color_rgb = Some(readable_username_color(raw));
                    }
                }
                "badge-info" => {
                    for bi in v.split(',').filter(|s| !s.is_empty()) {
                        if let Some((bk, bv)) = bi.split_once('/') {
                            if bk == "subscriber" || bk == "founder" {
                                if let Ok(m) = bv.parse::<u32>() {
                                    info.sub_months = Some(m);
                                }
                            }
                        }
                    }
                }
                "badges" => {
                    for b in v.split(',').filter(|s| !s.is_empty()) {
                        if let Some((set_id, version)) = b.split_once('/') {
                            info.badge_pairs.push((set_id.to_string(), version.to_string()));
                        }
                        match b.split('/').next().unwrap_or("") {
                            "broadcaster" => {
                                info.is_broadcaster = true;
                                info.badges.push("LIVE".into());
                            }
                            "moderator" => {
                                info.is_mod = true;
                                info.badges.push("MOD".into());
                            }
                            "vip" => {
                                info.is_vip = true;
                                info.badges.push("VIP".into());
                            }
                            "subscriber" | "founder" => {
                                info.is_subscriber = true;
                                info.badges.push("SUB".into());
                            }
                            "premium" => {
                                info.badges.push("PRIME".into());
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Some(info)
}

/// Parses Twitch IRCv3 `PRIVMSG` and `USERNOTICE` lines with tags & native Twitch emote ranges.
fn extract_irc_body(msg_part: &str) -> Option<&str> {
    if let Some((_, body)) = msg_part.split_once(" :") {
        return Some(body);
    }
    // RFC 1459 / Robotty historical single-word PRIVMSG without leading ':' (e.g. `PRIVMSG #kaydop mdrrrrrrrrrrr`)
    let (_, trailing) = msg_part.split_once(' ')?;
    Some(trailing.strip_prefix(':').unwrap_or(trailing))
}

pub fn parse_irc_line(line: &str) -> Option<ChatMessage> {
    let mut rest = line;
    let mut tags: HashMap<&str, &str> = HashMap::new();
    if let Some(after_at) = rest.strip_prefix('@') {
        let (tag_part, remaining) = after_at.split_once(' ')?;
        for kv in tag_part.split(';') {
            if let Some((k, v)) = kv.split_once('=') {
                tags.insert(k, v);
            }
        }
        rest = remaining;
    }

    let is_privmsg = rest.contains(" PRIVMSG #");
    let is_notice = rest.contains(" USERNOTICE #") || rest.contains(" NOTICE #");
    if !is_privmsg && !is_notice {
        return None;
    }

    let mut notice_params: HashMap<String, String> = HashMap::new();
    let (text, notice_header) = if is_privmsg {
        let (_, msg_part) = rest.split_once(" PRIVMSG #")?;
        let body = extract_irc_body(msg_part)?;
        (body.to_string(), None)
    } else if rest.contains(" NOTICE #") {
        let (_, msg_part) = rest.split_once(" NOTICE #")?;
        let body = extract_irc_body(msg_part)?;
        notice_params.insert("raw_body".into(), body.to_string());
        (body.to_string(), None)
    } else {
        notice_params = extract_usernotice_params(&tags);
        let sys_en = format_usernotice_en(&tags);
        let extra = rest
            .split_once(" USERNOTICE #")
            .and_then(|(_, m)| extract_irc_body(m))
            .unwrap_or("");
        // Keep `extra` untouched in `text` so Twitch `emotes=` char offsets match 100%!
        (
            extra.to_string(),
            if sys_en.is_empty() { None } else { Some(sys_en) },
        )
    };
    let notice_color = tags
        .get("msg-param-color")
        .copied()
        .filter(|s| !s.is_empty())
        .map(String::from);

    let sender_login = tags
        .get("login")
        .copied()
        .or_else(|| rest.strip_prefix(':').and_then(|r| r.split('!').next()))
        .unwrap_or("anonymous")
        .to_string();

    let sender_display = tags
        .get("display-name")
        .copied()
        .filter(|s| !s.is_empty())
        .unwrap_or(&sender_login)
        .to_string();

    let source_room_id = tags
        .get("source-room-id")
        .copied()
        .filter(|s| !s.is_empty())
        .map(String::from);
    let badges_raw = tags
        .get("source-badges")
        .copied()
        .filter(|s| !s.is_empty())
        .or_else(|| tags.get("badges").copied())
        .unwrap_or("");
    let mut badges = Vec::new();
    let mut badge_pairs = Vec::new();
    let mut is_mod = false;
    let mut is_vip = false;
    let mut is_broadcaster = false;
    for b in badges_raw.split(',').filter(|s| !s.is_empty()) {
        if let Some((set_id, version)) = b.split_once('/') {
            badge_pairs.push((set_id.to_string(), version.to_string()));
        }
        let name = b.split('/').next().unwrap_or("");
        match name {
            "broadcaster" => { is_broadcaster = true; badges.push("LIVE".into()); }
            "moderator" => { is_mod = true; badges.push("MOD".into()); }
            "vip" => { is_vip = true; badges.push("VIP".into()); }
            "subscriber" | "founder" => badges.push("SUB".into()),
            "premium" => badges.push("PRIME".into()),
            _ => {}
        }
    }

    let twitch_emotes = parse_twitch_emotes_tag(tags.get("emotes").copied().unwrap_or(""));
    let twitch_gifs = parse_twitch_gifs_tag(
        tags.get("gifs")
            .copied()
            .filter(|s| !s.is_empty())
            .or_else(|| tags.get("source-gifs").copied())
            .unwrap_or(""),
    );
    let bits = tags
        .get("bits")
        .copied()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);

    let raw_color = tags.get("color").copied().unwrap_or("");
    let raw_color_rgb = parse_hex_color(raw_color).unwrap_or_else(|| deterministic_color(&sender_login));
    let color_rgb = readable_username_color(raw_color_rgb);

    let timestamp_ms = tags
        .get("tmi-sent-ts")
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or_else(|| Utc::now().timestamp_millis());

    let sub_months = tags
        .get("badge-info")
        .copied()
        .unwrap_or("")
        .split(',')
        .find_map(|kv| {
            let (k, v) = kv.split_once('/')?;
            if k == "subscriber" || k == "founder" {
                v.parse::<u32>().ok()
            } else {
                None
            }
        });

    Some(ChatMessage {
        id: tags.get("id").copied().unwrap_or("").to_string(),
        timestamp_ms,
        sender_login,
        sender_display,
        color_rgb,
        raw_color_rgb,
        badges,
        badge_pairs,
        sub_months,
        text,
        twitch_emotes,
        twitch_gifs,
        bits,
        is_notice,
        notice_msg_id: effective_notice_msg_id(&tags).map(String::from),
        notice_header,
        notice_color,
        notice_params,
        is_first_msg: tags.get("first-msg").copied() == Some("1"),
        is_mod,
        is_vip,
        is_broadcaster,
        reply_parent_user: tags
            .get("reply-parent-display-name")
            .copied()
            .or_else(|| tags.get("reply-parent-user-login").copied())
            .filter(|s| !s.is_empty())
            .map(unescape_irc_tag),
        reply_parent_msg_id: tags
            .get("reply-parent-msg-id")
            .copied()
            .filter(|s| !s.is_empty())
            .map(String::from),
        reply_parent_msg_body: tags
            .get("reply-parent-msg-body")
            .copied()
            .filter(|s| !s.is_empty())
            .map(unescape_irc_tag),
        reply_thread_parent_msg_id: tags
            .get("reply-thread-parent-msg-id")
            .copied()
            .filter(|s| !s.is_empty())
            .map(String::from),
        reply_thread_parent_user: tags
            .get("reply-thread-parent-display-name")
            .copied()
            .or_else(|| tags.get("reply-thread-parent-user-login").copied())
            .filter(|s| !s.is_empty())
            .map(unescape_irc_tag),
        source_room_id,
        is_historical: tags.get("historical").copied() == Some("1"),
        repeat_count: 1,
    })
}

fn effective_notice_msg_id<'a>(tags: &HashMap<&'a str, &'a str>) -> Option<&'a str> {
    let raw = tags.get("msg-id").copied().filter(|s| !s.is_empty())?;
    if raw == "sharedchatnotice" {
        if let Some(src) = tags.get("source-msg-id").copied().filter(|s| !s.is_empty()) {
            return Some(src);
        }
    }
    Some(raw)
}

fn notice_param<'a>(tags: &HashMap<&'a str, &'a str>, key: &str, src_key: &str) -> Option<&'a str> {
    if tags.get("msg-id").copied() == Some("sharedchatnotice") {
        if let Some(v) = tags.get(src_key).copied().filter(|s| !s.is_empty()) {
            return Some(v);
        }
    }
    tags.get(key).copied().filter(|s| !s.is_empty())
}

fn extract_usernotice_params(tags: &HashMap<&str, &str>) -> HashMap<String, String> {
    let mut p = HashMap::new();
    let user = tags
        .get("display-name")
        .copied()
        .filter(|s| !s.is_empty())
        .or_else(|| tags.get("login").copied())
        .map(unescape_irc_tag)
        .unwrap_or_default();
    if !user.is_empty() {
        p.insert("user".into(), user);
    }
    if let Some(plan) = notice_param(tags, "msg-param-sub-plan", "source-msg-param-sub-plan") {
        p.insert("plan".into(), plan.to_string());
    }
    if let Some(m) = notice_param(tags, "msg-param-cumulative-months", "source-msg-param-cumulative-months")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n > 0)
    {
        p.insert("months".into(), m.to_string());
    }
    let share_streak = notice_param(tags, "msg-param-should-share-streak", "source-msg-param-should-share-streak") == Some("1");
    if share_streak {
        if let Some(st) = notice_param(tags, "msg-param-streak-months", "source-msg-param-streak-months")
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n > 1)
        {
            p.insert("streak".into(), st.to_string());
        }
    }
    if let Some(recip) = notice_param(tags, "msg-param-recipient-display-name", "source-msg-param-recipient-display-name")
        .or_else(|| notice_param(tags, "msg-param-recipient-user-name", "source-msg-param-recipient-user-name"))
        .map(unescape_irc_tag)
    {
        p.insert("recipient".into(), recip);
    }
    if let Some(cnt) = notice_param(tags, "msg-param-mass-gift-count", "source-msg-param-mass-gift-count") {
        p.insert("count".into(), cnt.to_string());
    }
    if let Some(raider) = notice_param(tags, "msg-param-displayName", "source-msg-param-displayName")
        .map(unescape_irc_tag)
    {
        p.insert("raider".into(), raider);
    }
    if let Some(vc) = notice_param(tags, "msg-param-viewerCount", "source-msg-param-viewerCount") {
        p.insert("viewers".into(), vc.to_string());
    }
    if let Some(val) = notice_param(tags, "msg-param-value", "source-msg-param-value") {
        p.insert("value".into(), val.to_string());
    }
    if let Some(thr) = notice_param(tags, "msg-param-threshold", "source-msg-param-threshold") {
        p.insert("threshold".into(), thr.to_string());
    }
    if let Some(sys) = tags.get("system-msg").copied().filter(|s| !s.is_empty()).map(unescape_irc_tag) {
        p.insert("system_msg".into(), sys);
    }
    p
}

fn format_sub_plan_en(plan: Option<&str>) -> &'static str {
    match plan.unwrap_or("") {
        "Prime" => "with Prime",
        "2000" => "at Tier 2",
        "3000" => "at Tier 3",
        _ => "at Tier 1",
    }
}

fn format_usernotice_en(tags: &HashMap<&str, &str>) -> String {
    let msg_id = effective_notice_msg_id(tags).unwrap_or("");
    let user = tags
        .get("display-name")
        .copied()
        .filter(|s| !s.is_empty())
        .or_else(|| tags.get("login").copied())
        .map(unescape_irc_tag)
        .unwrap_or_else(|| "A viewer".to_string());
    let plan = format_sub_plan_en(notice_param(tags, "msg-param-sub-plan", "source-msg-param-sub-plan"));
    let months = notice_param(tags, "msg-param-cumulative-months", "source-msg-param-cumulative-months")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let streak = notice_param(tags, "msg-param-streak-months", "source-msg-param-streak-months")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let share_streak = notice_param(tags, "msg-param-should-share-streak", "source-msg-param-should-share-streak") == Some("1");

    match msg_id {
        "sub" => format!("{user} subscribed {plan}!"),
        "resub" => {
            if months > 0 && share_streak && streak > 1 {
                format!("{user} subscribed {plan} · {months} months ({streak}-month streak)!")
            } else if months > 0 {
                format!("{user} subscribed {plan} · {months} months!")
            } else {
                format!("{user} resubscribed {plan}!")
            }
        }
        "subgift" | "anonsubgift" => {
            let recip = notice_param(tags, "msg-param-recipient-display-name", "source-msg-param-recipient-display-name")
                .or_else(|| notice_param(tags, "msg-param-recipient-user-name", "source-msg-param-recipient-user-name"))
                .map(unescape_irc_tag)
                .unwrap_or_else(|| "a viewer".to_string());
            let giver = if msg_id == "anonsubgift" {
                "An anonymous gifter".to_string()
            } else {
                user
            };
            format!("{giver} gifted a {plan} sub to {recip}!")
        }
        "submysterygift" => {
            let count = notice_param(tags, "msg-param-mass-gift-count", "source-msg-param-mass-gift-count").unwrap_or("1");
            format!("{user} is gifting {count} {plan} subs to the community!")
        }
        "primepaidupgrade" => format!("{user} converted from a Prime sub to a {plan} sub!"),
        "giftpaidupgrade" | "anongiftpaidupgrade" => {
            format!("{user} is continuing their gifted sub!")
        }
        "raid" => {
            let raider = notice_param(tags, "msg-param-displayName", "source-msg-param-displayName")
                .map(unescape_irc_tag)
                .unwrap_or(user);
            let viewers = notice_param(tags, "msg-param-viewerCount", "source-msg-param-viewerCount").unwrap_or("0");
            format!("{raider} is raiding with {viewers} viewers!")
        }
        "announcement" => format!("Announcement from {user}"),
        "viewermilestone" => {
            let val = notice_param(tags, "msg-param-value", "source-msg-param-value").unwrap_or("");
            if !val.is_empty() {
                format!("{user} reached a {val}-stream watch streak!")
            } else {
                format!("{user} reached a watch milestone!")
            }
        }
        "bitsbadgetier" => {
            let tier = notice_param(tags, "msg-param-threshold", "source-msg-param-threshold").unwrap_or("");
            format!("{user} unlocked the {tier} Bits badge!")
        }
        _ => tags
            .get("system-msg")
            .copied()
            .map(unescape_irc_tag)
            .unwrap_or_default(),
    }
}

fn parse_twitch_emotes_tag(raw: &str) -> Vec<TwitchEmoteRange> {
    let mut out = Vec::new();
    if raw.is_empty() {
        return out;
    }
    for group in raw.split('/') {
        let Some((id, positions)) = group.split_once(':') else {
            continue;
        };
        for pos in positions.split(',') {
            if let Some((s, e)) = pos.split_once('-') {
                if let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) {
                    out.push(TwitchEmoteRange {
                        id: id.to_string(),
                        start,
                        end,
                    });
                }
            }
        }
    }
    out.sort_by_key(|r| r.start);
    out
}

fn is_allowed_twitch_gif_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty()
        || url
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '<' | '>'))
    {
        return false;
    }
    let Some((authority, path_and_query)) = rest.split_once('/') else {
        return false;
    };
    if authority.is_empty()
        || path_and_query.is_empty()
        || authority.contains('@')
        || authority.contains(':')
        || !authority
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
    {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    let is_giphy_media = host == "i.giphy.com"
        || host == "media.giphy.com"
        || host
            .strip_prefix("media")
            .and_then(|s| s.strip_suffix(".giphy.com"))
            .is_some_and(|digits| !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()));
    is_giphy_media || host.ends_with(".jtvnw.net")
}

fn parse_twitch_gifs_tag(raw: &str) -> Vec<TwitchGifRange> {
    let mut out = Vec::new();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return out;
    }
    for entry in trimmed.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let mut parts = entry.splitn(3, '|');
        let Some(pos_part) = parts.next().map(str::trim) else {
            continue;
        };
        let Some(id_raw) = parts.next().map(str::trim) else {
            continue;
        };
        let url_raw = parts.next().map(str::trim).unwrap_or("");
        let Some((s, e)) = pos_part.split_once('-') else {
            continue;
        };
        let (Ok(start), Ok(end)) = (s.parse::<usize>(), e.parse::<usize>()) else {
            continue;
        };
        if end < start {
            continue;
        }
        let id = unescape_irc_tag(id_raw);
        let url_unescaped = unescape_irc_tag(url_raw);
        let url = if !url_unescaped.is_empty() {
            if !is_allowed_twitch_gif_url(&url_unescaped) {
                continue;
            }
            url_unescaped
        } else if !id.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            format!("https://media.giphy.com/media/{id}/giphy.gif")
        } else {
            continue;
        };
        out.push(TwitchGifRange {
            id,
            url,
            start,
            end,
        });
    }
    out.sort_by_key(|r| r.start);
    out
}

fn parse_hex_color(s: &str) -> Option<[u8; 3]> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

fn deterministic_color(name: &str) -> [u8; 3] {
    // Official 15 Twitch default username colors
    const PALETTE: &[[u8; 3]] = &[
        [255, 0, 0],     // Red #FF0000
        [0, 0, 255],     // Blue #0000FF
        [0, 128, 0],     // Green #008000
        [178, 34, 34],   // FireBrick #B22222
        [255, 127, 80],  // Coral #FF7F50
        [154, 205, 50],  // YellowGreen #9ACD32
        [255, 69, 0],    // OrangeRed #FF4500
        [46, 139, 87],   // SeaGreen #2E8B57
        [218, 165, 32],  // GoldenRod #DAA520
        [210, 105, 30],  // Chocolate #D2691E
        [95, 158, 160],  // CadetBlue #5F9EA0
        [30, 144, 255],  // DodgerBlue #1E90FF
        [255, 105, 180], // HotPink #FF69B4
        [138, 43, 226],  // BlueViolet #8A2BE2
        [0, 255, 127],   // SpringGreen #00FF7F
    ];
    let hash: usize = name
        .bytes()
        .fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

pub fn readable_username_color(rgb: [u8; 3]) -> [u8; 3] {
    fn rel_lum(c: [u8; 3]) -> f32 {
        let lin = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
    }
    if rel_lum(rgb) >= 0.22 {
        return rgb;
    }
    let (r, g, b) = (rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let mut l = (max + min) * 0.5;
    let mut s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    let h = if d == 0.0 {
        0.0
    } else if (max - r).abs() < f32::EPSILON {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if (max - g).abs() < f32::EPSILON {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    if s > 0.05 {
        s = s.clamp(0.58, 0.92);
    }
    let hsl_to_rgb = |h: f32, s: f32, l: f32| -> [u8; 3] {
        if s == 0.0 {
            let v = (l * 255.0).round().clamp(0.0, 255.0) as u8;
            return [v, v, v];
        }
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        let hue2rgb = |mut t: f32| -> f32 {
            if t < 0.0 { t += 1.0; }
            if t > 1.0 { t -= 1.0; }
            if t < 1.0 / 6.0 { return p + (q - p) * 6.0 * t; }
            if t < 0.5 { return q; }
            if t < 2.0 / 3.0 { return p + (q - p) * (2.0 / 3.0 - t) * 6.0; }
            p
        };
        [
            (hue2rgb(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
            (hue2rgb(h) * 255.0).round().clamp(0.0, 255.0) as u8,
            (hue2rgb(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
        ]
    };
    l = l.max(0.58);
    let mut out = hsl_to_rgb(h, s, l);
    for _ in 0..10 {
        if rel_lum(out) >= 0.24 || l >= 0.82 {
            break;
        }
        l = (l + 0.03).min(0.82);
        out = hsl_to_rgb(h, s, l);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_twitch_privmsg_with_badges_reply_and_emotes() {
        let raw = "@badge-info=;badges=moderator/1,subscriber/12;color=#000080;display-name=SampleUser;emotes=25:6-10;first-msg=0;id=abc-123;reply-parent-display-name=StreamerOne;tmi-sent-ts=1730000000000 :sampleuser!sampleuser@sampleuser.tmi.twitch.tv PRIVMSG #streamerone :gg wp Kappa";
        let msg = parse_irc_line(raw).unwrap();
        assert_eq!(msg.sender_display, "SampleUser");
        assert!(msg.is_mod);
        assert_eq!(msg.reply_parent_user.as_deref(), Some("StreamerOne"));
        assert_eq!(msg.twitch_emotes.len(), 1);
        assert_eq!(msg.twitch_emotes[0].id, "25");
        assert!(msg.color_rgb[0] > 50);
        assert!(!msg.is_historical);
    }

    #[test]
    fn parses_robotty_historical_single_word_without_colon() {
        let raw = "@badges=glitchcon2020/1;color=#FFFFFF;display-name=ViewerTwo;historical=1;id=b39b0a96;tmi-sent-ts=1796807937619 :viewertwo!viewertwo@viewertwo.tmi.twitch.tv PRIVMSG #streamerone mdrrrrrrrrrrr";
        let msg = parse_irc_line(raw).unwrap();
        assert_eq!(msg.sender_display, "ViewerTwo");
        assert_eq!(msg.text, "mdrrrrrrrrrrr");
        assert!(msg.is_historical);
    }

    #[test]
    fn parses_helix_user_emotes_across_scopes() {
        let sample = serde_json::json!([
            {
                "id": "emotesv2_111",
                "name": "apolLol",
                "emote_type": "subscriptions",
                "emote_set_id": "9991",
                "owner_id": "44444",
                "format": ["static", "animated"]
            },
            {
                "id": "emotesv2_222",
                "name": "chFollowLol",
                "emote_type": "follower",
                "emote_set_id": "9992",
                "owner_id": "12345",
                "format": ["static"]
            },
            {
                "id": "425618",
                "name": "LUL",
                "emote_type": "globals",
                "emote_set_id": "0",
                "owner_id": "0",
                "format": ["static"]
            }
        ]);
        let mut map = HashMap::new();
        let mut owned = std::collections::HashSet::new();
        let mut seq = 0u32;
        let n = ingest_helix_user_emotes(&mut map, &mut owned, &sample, "12345", &mut seq);
        assert_eq!(n, 3);
        assert!(owned.contains("apolLol"));
        assert_eq!(map["apolLol"].scope, "unlocked");
        assert!(map["apolLol"].animated);
        assert!(!map["apolLol"].locked);
        assert_eq!(map["chFollowLol"].scope, "channel");
        assert_eq!(map["LUL"].scope, "global");
    }

    #[test]
    fn parses_usernotice_params_for_localization() {
        let gift = "@display-name=Alice;login=alice;msg-id=subgift;msg-param-recipient-display-name=Bob;msg-param-sub-plan=1000 :tmi.twitch.tv USERNOTICE #streamerone";
        let m = parse_irc_line(gift).unwrap();
        assert!(m.is_notice);
        assert_eq!(m.notice_msg_id.as_deref(), Some("subgift"));
        assert_eq!(m.notice_params.get("user").map(String::as_str), Some("Alice"));
        assert_eq!(m.notice_params.get("recipient").map(String::as_str), Some("Bob"));
        assert_eq!(m.notice_params.get("plan").map(String::as_str), Some("1000"));
        assert!(!m.notice_header.as_deref().unwrap_or("").contains("offert"));

        let streak = "@display-name=Icy;login=icy;msg-id=viewermilestone;msg-param-value=55 :tmi.twitch.tv USERNOTICE #streamerone";
        let ms = parse_irc_line(streak).unwrap();
        assert_eq!(ms.notice_msg_id.as_deref(), Some("viewermilestone"));
        assert_eq!(ms.notice_params.get("value").map(String::as_str), Some("55"));

        // Shared Chat resub: msg-id=sharedchatnotice + source-msg-id=resub must resolve to "resub" with full params!
        let shared = "@display-name=Ozgun68;login=ozgun68;msg-id=sharedchatnotice;source-msg-id=resub;source-msg-param-sub-plan=Prime;source-msg-param-cumulative-months=83;source-msg-param-should-share-streak=1;source-msg-param-streak-months=31;system-msg=Ozgun68\\ssubscribed\\swith\\sPrime. :tmi.twitch.tv USERNOTICE #kamet0 :Presque 7 ans de sub";
        let sm = parse_irc_line(shared).expect("sharedchatnotice resub parses");
        assert_eq!(sm.notice_msg_id.as_deref(), Some("resub"));
        assert_eq!(sm.notice_params.get("plan").map(String::as_str), Some("Prime"));
        assert_eq!(sm.notice_params.get("months").map(String::as_str), Some("83"));
        assert_eq!(sm.notice_params.get("streak").map(String::as_str), Some("31"));
        assert_eq!(sm.text, "Presque 7 ans de sub");
    }

    #[test]
    fn parses_irc_privmsg_bits_tag_and_cheermote_gql_global_and_partner() {
        let cheer_irc = "@badges=bits/100;bits=100;color=#1E90FF;display-name=Icy;id=msg-cheer-1;tmi-sent-ts=1797000000000 :icy!icy@icy.tmi.twitch.tv PRIVMSG #lirik :Cheer100 I looked into it";
        let cm = parse_irc_line(cheer_irc).expect("cheer privmsg parses");
        assert_eq!(cm.bits, 100);
        assert_eq!(cm.text, "Cheer100 I looked into it");

        let fake_irc = "@badges=subscriber/12;color=#1E90FF;display-name=Troll;id=msg-nocheer;tmi-sent-ts=1797000000001 :troll!troll@troll.tmi.twitch.tv PRIVMSG #lirik :Cheer10000 fake";
        let fm = parse_irc_line(fake_irc).expect("non-cheer privmsg parses");
        assert_eq!(fm.bits, 0);

        let gql_sample = serde_json::json!({
            "data": {
                "cheerConfig": {
                    "displayConfig": {
                        "colors": [
                            { "bits": 1, "color": "#979797" },
                            { "bits": 100, "color": "#9c3ee8" },
                            { "bits": 1000, "color": "#1db2a5" }
                        ]
                    },
                    "groups": [{
                        "templateURL": "https://d3aqoihi2n8ty8.cloudfront.net/actions/PREFIX/BACKGROUND/ANIMATION/TIER/SCALE.EXTENSION",
                        "nodes": [{
                            "prefix": "Cheer",
                            "type": "GLOBAL_FIRST_PARTY",
                            "tiers": [{ "bits": 1 }, { "bits": 100 }, { "bits": 1000 }]
                        }]
                    }]
                },
                "user": {
                    "cheer": {
                        "cheerGroups": [{
                            "templateURL": "https://d3aqoihi2n8ty8.cloudfront.net/partner-actions/26301881/uuid-1/TIER/BACKGROUND/ANIMATION/SCALE.EXTENSION",
                            "nodes": [{
                                "prefix": "sodaCheer",
                                "type": "CUSTOM",
                                "tiers": [{ "bits": 1 }, { "bits": 100 }]
                            }]
                        }]
                    }
                }
            }
        });
        let map = parse_twitch_cheermotes_gql(&gql_sample);
        let cheer = &map["cheer"];
        assert_eq!(cheer.prefix, "Cheer");
        assert_eq!(cheer.scope, "global");
        assert_eq!(cheer.tiers.len(), 3);
        assert_eq!(cheer.tiers[1].min_bits, 100);
        assert_eq!(cheer.tiers[1].color, "#9c3ee8");
        assert_eq!(
            cheer.tiers[1].image_url,
            "https://d3aqoihi2n8ty8.cloudfront.net/actions/cheer/dark/animated/100/2.gif"
        );
        assert_eq!(
            cheer.tiers[1].hd_url,
            "https://d3aqoihi2n8ty8.cloudfront.net/actions/cheer/dark/animated/100/4.gif"
        );

        let partner = &map["sodacheer"];
        assert_eq!(partner.prefix, "sodaCheer");
        assert_eq!(partner.scope, "channel");
        assert_eq!(
            partner.tiers[1].image_url,
            "https://d3aqoihi2n8ty8.cloudfront.net/partner-actions/26301881/uuid-1/100/dark/animated/2.gif"
        );
    }

    #[test]
    fn parses_irc_privmsg_twitch_gifs_tag_and_rejects_unsafe_urls() {
        let gif_url = "https://media4.giphy.com/media/joSNxeswxuc74Juo8X/giphy.gif?cid=095d7a5d&ep=v1_gifs_trending&rid=giphy.gif&ct=g";
        let raw = format!(
            "@badges=subscriber/12;color=#1E90FF;display-name=scooter2780;gifs=0-29|joSNxeswxuc74Juo8X|{gif_url};id=gif-msg-1;tmi-sent-ts=1797953700000 :scooter2780!scooter2780@scooter2780.tmi.twitch.tv PRIVMSG #mewstelle :[Cat Relaxing GIF by The Dodo]"
        );
        let msg = parse_irc_line(&raw).expect("gif privmsg parses");
        assert_eq!(msg.text, "[Cat Relaxing GIF by The Dodo]");
        assert_eq!(msg.twitch_gifs.len(), 1);
        assert_eq!(msg.twitch_gifs[0].id, "joSNxeswxuc74Juo8X");
        assert_eq!(msg.twitch_gifs[0].url, gif_url);
        assert_eq!(msg.twitch_gifs[0].start, 0);
        assert_eq!(msg.twitch_gifs[0].end, 29);

        // Fallback URL reconstruction when only an alphanumeric GIPHY ID is present + multiple entries sorted
        let multi = parse_twitch_gifs_tag(
            "15-24|secondId_2|,0-9|firstId-1|https://i.giphy.com/media/firstId-1/200.webp",
        );
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].start, 0);
        assert_eq!(multi[0].url, "https://i.giphy.com/media/firstId-1/200.webp");
        assert_eq!(multi[1].start, 15);
        assert_eq!(
            multi[1].url,
            "https://media.giphy.com/media/secondId_2/giphy.gif"
        );

        // Shared Chat fallback (`source-gifs=`) when `gifs=` is empty
        let shared = "@display-name=Viewer;gifs=;source-gifs=0-9|abc123|https://media.giphy.com/media/abc123/giphy.gif :viewer!viewer@viewer.tmi.twitch.tv PRIVMSG #ch :[Test GIF]";
        let sm = parse_irc_line(shared).expect("shared gif privmsg parses");
        assert_eq!(sm.twitch_gifs.len(), 1);
        assert_eq!(sm.twitch_gifs[0].id, "abc123");

        // Unsafe URLs and malformed ranges must be rejected
        let bad = parse_twitch_gifs_tag(
            "0-5|a|http://media.giphy.com/media/a/giphy.gif,\
             0-5|b|https://evil.com/giphy.com/x.gif,\
             0-5|c|https://giphy.com@evil.com/x.gif,\
             0-5|d|https://notgiphy.com/x.gif,\
             0-5|e|javascript:alert(1),\
             10-5|f|https://media.giphy.com/media/f/giphy.gif,\
             0-5|../bad|",
        );
        assert!(bad.is_empty());
    }
}
