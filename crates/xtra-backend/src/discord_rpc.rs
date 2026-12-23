use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
#[cfg(windows)]
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Built-in official XtraPlus Desktop Discord Application ID (public, non-secret).
/// Used automatically over Discord's local desktop IPC pipe (zero login, zero setup).
pub const DEFAULT_DISCORD_CLIENT_ID: &str = "1580640819973460081";

/// Public XtraPlus Desktop icon used as small corner badge (or fallback artwork) on Discord Rich Presence cards.
pub const DEFAULT_SMALL_BADGE_URL: &str =
    "https://raw.githubusercontent.com/razeNFR/XtraPlus-Desktop/main/electron/icons/icon.png";

/// Minimum gap between consecutive `SET_ACTIVITY` updates (trailing-edge debounce, LiMusic-style)
/// so Discord's local IPC never silently drops rapid stream/pause/DVR transitions.
const MIN_PUSH_GAP: Duration = Duration::from_millis(2_500);

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DiscordButtonInput {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct DiscordActivityInput {
    #[serde(default = "default_watching_type")]
    pub activity_type: u8,
    #[serde(default)]
    pub status_display_type: Option<u8>,
    #[serde(default)]
    pub details: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub large_image: Option<String>,
    #[serde(default)]
    pub large_text: Option<String>,
    #[serde(default)]
    pub small_image: Option<String>,
    #[serde(default)]
    pub small_text: Option<String>,
    #[serde(default)]
    pub start_timestamp: Option<i64>,
    #[serde(default)]
    pub end_timestamp: Option<i64>,
    #[serde(default)]
    pub buttons: Vec<DiscordButtonInput>,
}

fn default_watching_type() -> u8 {
    3
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscordRpcStatus {
    pub enabled: bool,
    pub connected: bool,
    pub has_client_id: bool,
    pub state: String,
    pub username: Option<String>,
    pub last_error: Option<String>,
}

impl Default for DiscordRpcStatus {
    fn default() -> Self {
        Self {
            enabled: false,
            connected: false,
            has_client_id: !DEFAULT_DISCORD_CLIENT_ID.is_empty(),
            state: "disabled".to_string(),
            username: None,
            last_error: None,
        }
    }
}

enum RpcCommand {
    Update {
        enabled: bool,
        client_id: String,
        activity: Option<DiscordActivityInput>,
    },
    Disable,
}

#[derive(Clone)]
pub struct DiscordRpcManager {
    tx: Sender<RpcCommand>,
    status: Arc<RwLock<DiscordRpcStatus>>,
}

impl DiscordRpcManager {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel::<RpcCommand>();
        let status = Arc::new(RwLock::new(DiscordRpcStatus::default()));
        let worker_status = status.clone();

        std::thread::Builder::new()
            .name("xtra-discord-rpc".to_string())
            .spawn(move || run_worker(rx, worker_status))
            .expect("spawn discord rpc thread");

        Self { tx, status }
    }

    pub fn update(
        &self,
        enabled: bool,
        client_id: String,
        activity: Option<DiscordActivityInput>,
    ) -> DiscordRpcStatus {
        let _ = self.tx.send(RpcCommand::Update {
            enabled,
            client_id,
            activity,
        });
        self.status()
    }

    pub fn disable(&self) {
        let _ = self.tx.send(RpcCommand::Disable);
    }

    pub fn status(&self) -> DiscordRpcStatus {
        self.status.read().clone()
    }
}

fn sanitize_str(input: Option<&str>, min_chars: usize, max_chars: usize) -> Option<String> {
    let trimmed = input?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(max_chars).collect();
    if truncated.chars().count() < min_chars {
        if min_chars == 2 && truncated.chars().count() == 1 {
            return Some(format!("{truncated} "));
        }
        return None;
    }
    Some(truncated)
}

fn sanitize_url(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return None;
    }
    if trimmed.len() > 512 {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn build_activity_json(input: &DiscordActivityInput) -> Value {
    let activity_type = match input.activity_type {
        0 | 2 | 3 => input.activity_type,
        _ => 3,
    };

    let mut act = serde_json::Map::new();
    act.insert("type".to_string(), json!(activity_type));
    if let Some(sdt) = input.status_display_type.filter(|&v| v <= 2) {
        act.insert("status_display_type".to_string(), json!(sdt));
    }

    if let Some(d) = sanitize_str(input.details.as_deref(), 2, 128) {
        act.insert("details".to_string(), json!(d));
    }
    if let Some(s) = sanitize_str(input.state.as_deref(), 2, 128) {
        act.insert("state".to_string(), json!(s));
    }

    let mut ts = serde_json::Map::new();
    if let Some(start) = input.start_timestamp.filter(|&v| v > 1_500_000_000) {
        ts.insert("start".to_string(), json!(start));
    }
    if let Some(end) = input.end_timestamp.filter(|&v| v > 1_500_000_000) {
        ts.insert("end".to_string(), json!(end));
    }
    if !ts.is_empty() {
        act.insert("timestamps".to_string(), Value::Object(ts));
    }

    let mut assets = serde_json::Map::new();
    let has_large = if let Some(img) = sanitize_str(input.large_image.as_deref(), 1, 256) {
        assets.insert("large_image".to_string(), json!(img));
        true
    } else {
        assets.insert("large_image".to_string(), json!(DEFAULT_SMALL_BADGE_URL));
        false
    };
    if let Some(txt) = sanitize_str(input.large_text.as_deref(), 2, 128) {
        assets.insert("large_text".to_string(), json!(txt));
    } else {
        assets.insert("large_text".to_string(), json!("XtraPlus Desktop"));
    }
    if let Some(img) = sanitize_str(input.small_image.as_deref(), 1, 256) {
        assets.insert("small_image".to_string(), json!(img));
        if let Some(txt) = sanitize_str(input.small_text.as_deref(), 2, 128) {
            assets.insert("small_text".to_string(), json!(txt));
        }
    } else if has_large {
        assets.insert("small_image".to_string(), json!(DEFAULT_SMALL_BADGE_URL));
        let badge_txt = sanitize_str(input.small_text.as_deref(), 2, 128)
            .unwrap_or_else(|| "XtraPlus Desktop".to_string());
        assets.insert("small_text".to_string(), json!(badge_txt));
    }
    if !assets.is_empty() {
        act.insert("assets".to_string(), Value::Object(assets));
    }

    let mut buttons = Vec::new();
    for b in &input.buttons {
        if buttons.len() >= 2 {
            break;
        }
        if let (Some(label), Some(url)) = (
            sanitize_str(Some(&b.label), 1, 32),
            sanitize_url(&b.url),
        ) {
            buttons.push(json!({ "label": label, "url": url }));
        }
    }
    if !buttons.is_empty() {
        act.insert("buttons".to_string(), Value::Array(buttons));
    }

    Value::Object(act)
}

pub fn encode_ipc_frame(opcode: u32, payload: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(payload).unwrap_or_default();
    let mut buf = Vec::with_capacity(8 + body.len());
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    buf
}

pub fn decode_ipc_frame<R: Read>(reader: &mut R) -> std::io::Result<(u32, Value)> {
    let mut hdr = [0u8; 8];
    reader.read_exact(&mut hdr)?;
    let opcode = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    if len > 2 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Discord IPC frame too large",
        ));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    let val = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Ok((opcode, val))
}

/// A connected Discord IPC transport: a named pipe on Windows, a Unix
/// domain socket on macOS/Linux. Both are plain byte streams.
trait ReadWrite: Read + Write + Send {}
impl<T: Read + Write + Send> ReadWrite for T {}

struct IpcConn {
    pipe: Box<dyn ReadWrite>,
    nonce: u64,
}

/// Candidate Discord IPC endpoints, in the order they should be tried.
///
/// Windows exposes `\\.\pipe\discord-ipc-{0..9}` named pipes. macOS and
/// Linux expose Unix domain sockets named `discord-ipc-{0..9}` inside the
/// temp/runtime directory (`$TMPDIR` on macOS, `$XDG_RUNTIME_DIR` on
/// Linux), with `/tmp` as a fallback. Flatpak/Snap Discord builds place
/// the socket in an app-specific subdirectory of the runtime dir.
fn ipc_candidates() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        (0..10)
            .map(|idx| PathBuf::from(format!(r"\\.\pipe\discord-ipc-{idx}")))
            .collect()
    }
    #[cfg(unix)]
    {
        unix_socket_candidates(
            std::env::var("TMPDIR").ok().as_deref(),
            std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        )
    }
    #[cfg(not(any(windows, unix)))]
    {
        Vec::new()
    }
}

#[cfg(unix)]
fn unix_socket_candidates(tmpdir: Option<&str>, xdg_runtime_dir: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in [tmpdir, xdg_runtime_dir, Some("/tmp")] {
        if let Some(dir) = dir.map(str::trim).filter(|d| !d.is_empty()) {
            let path = PathBuf::from(dir);
            if !dirs.contains(&path) {
                dirs.push(path);
            }
        }
    }
    // Flatpak / Snap Discord socket locations, relative to the runtime dir.
    if let Some(xdg) = xdg_runtime_dir.map(str::trim).filter(|d| !d.is_empty()) {
        for sub in ["app/com.discordapp.Discord", "snap.discord"] {
            let path = PathBuf::from(xdg).join(sub);
            if !dirs.contains(&path) {
                dirs.push(path);
            }
        }
    }
    let mut candidates = Vec::new();
    for idx in 0..10 {
        for dir in &dirs {
            candidates.push(dir.join(format!("discord-ipc-{idx}")));
        }
    }
    candidates
}

fn open_ipc(path: &PathBuf) -> std::io::Result<Box<dyn ReadWrite>> {
    #[cfg(windows)]
    {
        let pipe = OpenOptions::new().read(true).write(true).open(path)?;
        Ok(Box::new(pipe))
    }
    #[cfg(unix)]
    {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        // Never block the worker forever on a stale socket.
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        Ok(Box::new(stream))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Discord IPC is not supported on this platform",
        ))
    }
}

impl IpcConn {
    fn connect(client_id: &str) -> Result<(Self, Option<String>), String> {
        let mut last_err = "Discord desktop app not detected".to_string();
        for path in ipc_candidates() {
            match open_ipc(&path) {
                Ok(mut pipe) => {
                    let handshake = json!({ "v": 1, "client_id": client_id });
                    let frame = encode_ipc_frame(0, &handshake);
                    if let Err(e) = pipe.write_all(&frame).and_then(|_| pipe.flush()) {
                        last_err = format!("Handshake write failed: {e}");
                        continue;
                    }
                    match decode_ipc_frame(&mut pipe) {
                        Ok((1, val)) => {
                            if val.get("evt").and_then(|v| v.as_str()) == Some("ERROR") {
                                let msg = val
                                    .pointer("/data/message")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Invalid Discord Application ID");
                                return Err(msg.to_string());
                            }
                            let user = val
                                .pointer("/data/user/global_name")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .or_else(|| val.pointer("/data/user/username").and_then(|v| v.as_str()))
                                .map(|s| s.to_string());
                            return Ok((
                                Self {
                                    pipe,
                                    nonce: 1,
                                },
                                user,
                            ));
                        }
                        Ok((2, val)) => {
                            let msg = val
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Discord closed IPC connection");
                            return Err(msg.to_string());
                        }
                        Ok(_) => continue,
                        Err(e) => {
                            last_err = format!("Handshake read failed: {e}");
                            continue;
                        }
                    }
                }
                Err(e) => {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        last_err = format!("IPC open error: {e}");
                    }
                }
            }
        }
        Err(last_err)
    }

    fn set_activity(&mut self, activity: Option<&DiscordActivityInput>) -> Result<(), String> {
        self.nonce = self.nonce.wrapping_add(1);
        let pid = std::process::id();
        let built_act = activity.map(build_activity_json);
        let args = match &built_act {
            Some(act) => json!({ "pid": pid, "activity": act }),
            None => json!({ "pid": pid }),
        };
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": args,
            "nonce": format!("xtra-{}", self.nonce),
        });
        let frame = encode_ipc_frame(1, &payload);
        self.pipe
            .write_all(&frame)
            .and_then(|_| self.pipe.flush())
            .map_err(|e| format!("IPC write error: {e}"))?;

        match decode_ipc_frame(&mut self.pipe) {
            Ok((1, val)) => {
                if val.get("evt").and_then(|v| v.as_str()) == Some("ERROR") {
                    let msg = val
                        .pointer("/data/message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Discord rejected activity");
                    xtra_core::diag::warn("DISCORD", format!("SET_ACTIVITY rejeté par Discord: {msg}"));
                    return Err(msg.to_string());
                }
                if let Some(ref act) = built_act {
                    let act_type = act.get("type").and_then(|v| v.as_u64()).unwrap_or(3);
                    let disp = act
                        .get("status_display_type")
                        .and_then(|v| v.as_u64())
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".to_string());
                    let details = act.get("details").and_then(|v| v.as_str()).unwrap_or("-");
                    let sent_btns: Vec<&str> = act
                        .get("buttons")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|b| b.get("label").and_then(|s| s.as_str()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let ack_btns = val
                        .pointer("/data/buttons")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    let has_end = act.pointer("/timestamps/end").is_some();
                    let has_start = act.pointer("/timestamps/start").is_some();
                    let ts_kind = match (has_start, has_end) {
                        (true, true) => "start+end(DVR)",
                        (true, false) => "start",
                        _ => "none",
                    };
                    xtra_core::diag::info(
                        "DISCORD",
                        format!(
                            "SET_ACTIVITY OK · type={act_type} · display={disp} · ts={ts_kind} · buttons={} [{}] (ack={ack_btns}) · « {details} »",
                            sent_btns.len(),
                            sent_btns.join(", ")
                        ),
                    );
                } else {
                    xtra_core::diag::info("DISCORD", "Activité Discord effacée (SET_ACTIVITY clear)");
                }
                Ok(())
            }
            Ok((2, _)) => Err("Discord closed IPC".to_string()),
            Ok((3, payload)) => {
                let _ = self.pipe.write_all(&encode_ipc_frame(4, &payload));
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(e) => Err(format!("IPC read error: {e}")),
        }
    }

    fn close(mut self) {
        let _ = self.set_activity(None);
        let close_frame = encode_ipc_frame(2, &json!({}));
        let _ = self.pipe.write_all(&close_frame);
        let _ = self.pipe.flush();
    }
}

fn resolve_effective_client_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    DEFAULT_DISCORD_CLIENT_ID.to_string()
}

fn run_worker(rx: mpsc::Receiver<RpcCommand>, status: Arc<RwLock<DiscordRpcStatus>>) {
    let mut conn: Option<IpcConn> = None;
    let mut enabled = false;
    let mut desired_client_id = DEFAULT_DISCORD_CLIENT_ID.to_string();
    let mut desired_activity: Option<DiscordActivityInput> = None;
    let mut last_sent_activity: Option<Option<DiscordActivityInput>> = None;
    let mut last_connect_attempt = Instant::now() - Duration::from_secs(60);
    let mut last_push_at: Option<Instant> = None;
    let mut pending_push = false;
    let mut connected_user: Option<String> = None;

    loop {
        let timeout = if enabled && conn.is_none() {
            Duration::from_secs(6)
        } else if enabled && conn.is_some() && pending_push {
            last_push_at
                .map(|t| MIN_PUSH_GAP.saturating_sub(t.elapsed()))
                .unwrap_or(Duration::ZERO)
                .max(Duration::from_millis(50))
        } else {
            Duration::from_secs(30)
        };

        let mut needs_sync = false;
        match rx.recv_timeout(timeout) {
            Ok(cmd) => {
                // Drain queued commands so rapid stream/pause changes coalesce into the latest state
                let mut latest = cmd;
                while let Ok(next) = rx.try_recv() {
                    latest = next;
                }
                match latest {
                    RpcCommand::Disable => {
                        enabled = false;
                        desired_activity = None;
                        last_sent_activity = None;
                        last_push_at = None;
                        pending_push = false;
                        connected_user = None;
                        if let Some(c) = conn.take() {
                            c.close();
                        }
                        *status.write() = DiscordRpcStatus {
                            enabled: false,
                            connected: false,
                            has_client_id: !resolve_effective_client_id(&desired_client_id).is_empty(),
                            state: "disabled".to_string(),
                            username: None,
                            last_error: None,
                        };
                        continue;
                    }
                    RpcCommand::Update {
                        enabled: en,
                        client_id,
                        activity,
                    } => {
                        enabled = en;
                        let eff_id = resolve_effective_client_id(&client_id);
                        if eff_id != desired_client_id {
                            desired_client_id = eff_id;
                            if let Some(c) = conn.take() {
                                c.close();
                            }
                            last_sent_activity = None;
                            last_push_at = None;
                            pending_push = false;
                            connected_user = None;
                            last_connect_attempt = Instant::now() - Duration::from_secs(60);
                        }
                        desired_activity = activity;
                        needs_sync = true;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if (enabled && conn.is_none() && !desired_client_id.is_empty())
                    || (enabled && conn.is_some() && pending_push)
                {
                    needs_sync = true;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Some(c) = conn.take() {
                    c.close();
                }
                break;
            }
        }

        if !needs_sync {
            continue;
        }

        if !enabled {
            if let Some(c) = conn.take() {
                c.close();
            }
            last_sent_activity = None;
            last_push_at = None;
            pending_push = false;
            connected_user = None;
            *status.write() = DiscordRpcStatus {
                enabled: false,
                connected: false,
                has_client_id: !desired_client_id.is_empty(),
                state: "disabled".to_string(),
                username: None,
                last_error: None,
            };
            continue;
        }

        if desired_client_id.is_empty() || !desired_client_id.chars().all(|c| c.is_ascii_digit()) {
            if let Some(c) = conn.take() {
                c.close();
            }
            *status.write() = DiscordRpcStatus {
                enabled: true,
                connected: false,
                has_client_id: false,
                state: "needs_client_id".to_string(),
                username: None,
                last_error: None,
            };
            continue;
        }

        if conn.is_none() {
            if last_connect_attempt.elapsed() < Duration::from_secs(3) {
                continue;
            }
            last_connect_attempt = Instant::now();
            match IpcConn::connect(&desired_client_id) {
                Ok((c, user)) => {
                    xtra_core::diag::info(
                        "APP",
                        format!(
                            "Discord Rich Presence connecté (user={})",
                            user.as_deref().unwrap_or("ok")
                        ),
                    );
                    connected_user = user;
                    conn = Some(c);
                    last_sent_activity = None;
                    last_push_at = None;
                    pending_push = false;
                }
                Err(err) => {
                    let is_missing = err.contains("not detected");
                    *status.write() = DiscordRpcStatus {
                        enabled: true,
                        connected: false,
                        has_client_id: true,
                        state: if is_missing {
                            "discord_not_running".to_string()
                        } else {
                            "error".to_string()
                        },
                        username: None,
                        last_error: Some(err),
                    };
                    continue;
                }
            }
        }

        let changed = last_sent_activity.as_ref() != Some(&desired_activity);
        if let Some(c) = conn.as_mut() {
            if changed {
                // Trailing-edge rate-limit floor (LiMusic-style):
                // Immediate on first push or clear (`None`); otherwise coalesce within MIN_PUSH_GAP
                // and flush automatically when the floor expires so Discord never drops updates.
                let rate_limited = desired_activity.is_some()
                    && last_sent_activity.is_some()
                    && last_push_at.map(|t| t.elapsed() < MIN_PUSH_GAP).unwrap_or(false);
                if rate_limited {
                    pending_push = true;
                    *status.write() = DiscordRpcStatus {
                        enabled: true,
                        connected: true,
                        has_client_id: true,
                        state: "connected".to_string(),
                        username: connected_user.clone(),
                        last_error: None,
                    };
                    continue;
                }

                match c.set_activity(desired_activity.as_ref()) {
                    Ok(()) => {
                        last_sent_activity = Some(desired_activity.clone());
                        last_push_at = Some(Instant::now());
                        pending_push = false;
                        *status.write() = DiscordRpcStatus {
                            enabled: true,
                            connected: true,
                            has_client_id: true,
                            state: "connected".to_string(),
                            username: connected_user.clone(),
                            last_error: None,
                        };
                    }
                    Err(err) => {
                        xtra_core::diag::warn("APP", format!("Discord RPC déconnecté: {err}"));
                        conn = None;
                        last_sent_activity = None;
                        last_push_at = None;
                        pending_push = false;
                        connected_user = None;
                        *status.write() = DiscordRpcStatus {
                            enabled: true,
                            connected: false,
                            has_client_id: true,
                            state: "discord_not_running".to_string(),
                            username: None,
                            last_error: Some(err),
                        };
                    }
                }
            } else {
                pending_push = false;
                *status.write() = DiscordRpcStatus {
                    enabled: true,
                    connected: true,
                    has_client_id: true,
                    state: "connected".to_string(),
                    username: connected_user.clone(),
                    last_error: None,
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn ipc_frame_roundtrip() {
        let payload = json!({ "v": 1, "client_id": "1234567890" });
        let bytes = encode_ipc_frame(0, &payload);
        let mut cursor = Cursor::new(bytes);
        let (op, decoded) = decode_ipc_frame(&mut cursor).expect("decode");
        assert_eq!(op, 0);
        assert_eq!(decoded, payload);
    }

    #[test]
    fn sanitizes_activity_fields_utf8_and_buttons() {
        let long_fr = "É".repeat(160);
        let input = DiscordActivityInput {
            activity_type: 99, // invalid -> fallback 3 (Watching)
            status_display_type: Some(2),
            details: Some(long_fr),
            state: Some("A".to_string()), // 1 char -> padded to 2 chars
            large_image: Some("https://static-cdn.jtvnw.net/avatar.png".to_string()),
            large_text: Some("En direct · ZANKI0H".to_string()),
            small_image: None,
            small_text: Some("".to_string()),
            start_timestamp: Some(1_796_919_000),
            end_timestamp: None,
            buttons: vec![
                DiscordButtonInput {
                    label: "Regarder sur Twitch".to_string(),
                    url: "https://twitch.tv/zanki0h".to_string(),
                },
                DiscordButtonInput {
                    label: "Bad URL".to_string(),
                    url: "javascript:alert(1)".to_string(),
                },
                DiscordButtonInput {
                    label: "XtraPlus Desktop".to_string(),
                    url: "https://github.com/razeNFR/XtraPlus-Desktop".to_string(),
                },
                DiscordButtonInput {
                    label: "Third Ignored".to_string(),
                    url: "https://example.com".to_string(),
                },
            ],
        };
        let built = build_activity_json(&input);
        assert_eq!(built["type"], 3);
        assert_eq!(built["status_display_type"], 2);
        assert_eq!(built["details"].as_str().unwrap().chars().count(), 128);
        assert_eq!(built["state"].as_str().unwrap(), "A ");
        assert_eq!(
            built["assets"]["small_image"].as_str().unwrap(),
            DEFAULT_SMALL_BADGE_URL
        );
        assert_eq!(
            built["assets"]["small_text"].as_str().unwrap(),
            "XtraPlus Desktop"
        );
        let btns = built["buttons"].as_array().unwrap();
        assert_eq!(btns.len(), 2);
        assert_eq!(btns[0]["label"], "Regarder sur Twitch");
        assert_eq!(btns[1]["label"], "XtraPlus Desktop");
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_candidates_cover_tmpdir_xdg_and_tmp() {
        let candidates =
            unix_socket_candidates(Some("/var/folders/xx/T/"), Some("/run/user/1000"));
        // Index 0 is tried in every directory before index 1.
        assert_eq!(candidates[0], PathBuf::from("/var/folders/xx/T/discord-ipc-0"));
        assert_eq!(candidates[1], PathBuf::from("/run/user/1000/discord-ipc-0"));
        assert_eq!(candidates[2], PathBuf::from("/tmp/discord-ipc-0"));
        assert!(candidates.contains(&PathBuf::from(
            "/run/user/1000/app/com.discordapp.Discord/discord-ipc-0"
        )));
        assert!(candidates.contains(&PathBuf::from("/var/folders/xx/T/discord-ipc-9")));
        // Duplicate dirs (TMPDIR == /tmp) are collapsed.
        let deduped = unix_socket_candidates(Some("/tmp"), None);
        assert_eq!(deduped.len(), 10);
        assert_eq!(deduped[0], PathBuf::from("/tmp/discord-ipc-0"));
    }

    #[test]
    fn default_client_id_is_builtin_and_numeric() {
        assert_eq!(DEFAULT_DISCORD_CLIENT_ID, "1580640819973460081");
        assert!(DEFAULT_DISCORD_CLIENT_ID.chars().all(|c| c.is_ascii_digit()));
        assert_eq!(resolve_effective_client_id(""), "1580640819973460081");
        assert_eq!(resolve_effective_client_id("   "), "1580640819973460081");
        assert_eq!(DiscordRpcStatus::default().has_client_id, true);
    }
}
