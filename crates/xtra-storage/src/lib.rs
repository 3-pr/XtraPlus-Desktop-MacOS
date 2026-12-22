use anyhow::Result;
use chrono::{Datelike, Local, Timelike, Utc};
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use xtra_core::*;

const DPAPI_PREFIX: &str = "dpapi:";

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_to_bytes(hex: &str) -> Option<Vec<u8>> {
    if hex.len() % 2 != 0 {
        return None;
    }
    let raw = hex.as_bytes();
    let mut out = Vec::with_capacity(raw.len() / 2);
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for pair in raw.chunks_exact(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

#[cfg(target_os = "windows")]
mod token_dpapi {
    use std::ptr;

    #[repr(C)]
    struct DataBlob {
        cb_data: u32,
        pb_data: *mut u8,
    }

    const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
    const ENTROPY: &[u8] = b"XtraPlusDesktop-Token-v1";

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *const core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;

        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut core::ffi::c_void,
            p_prompt_struct: *const core::ffi::c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    }

    pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
        if plain.is_empty() || plain.len() > u32::MAX as usize {
            return None;
        }
        let in_blob = DataBlob {
            cb_data: plain.len() as u32,
            pb_data: plain.as_ptr() as *mut u8,
        };
        let entropy_blob = DataBlob {
            cb_data: ENTROPY.len() as u32,
            pb_data: ENTROPY.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &in_blob,
                ptr::null(),
                &entropy_blob,
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        let res = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let v = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut core::ffi::c_void);
            v
        };
        Some(res)
    }

    pub fn unprotect(cipher: &[u8]) -> Option<Vec<u8>> {
        if cipher.is_empty() || cipher.len() > u32::MAX as usize {
            return None;
        }
        let in_blob = DataBlob {
            cb_data: cipher.len() as u32,
            pb_data: cipher.as_ptr() as *mut u8,
        };
        let entropy_blob = DataBlob {
            cb_data: ENTROPY.len() as u32,
            pb_data: ENTROPY.as_ptr() as *mut u8,
        };
        let mut out_blob = DataBlob {
            cb_data: 0,
            pb_data: ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &in_blob,
                ptr::null_mut(),
                &entropy_blob,
                ptr::null_mut(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if ok == 0 || out_blob.pb_data.is_null() {
            return None;
        }
        let res = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pb_data, out_blob.cb_data as usize);
            let v = slice.to_vec();
            LocalFree(out_blob.pb_data as *mut core::ffi::c_void);
            v
        };
        Some(res)
    }
}

fn protect_stored_token(opt: &Option<String>) -> Option<String> {
    let raw = opt.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    if raw.starts_with(DPAPI_PREFIX) {
        return Some(raw.to_string());
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(enc) = token_dpapi::protect(raw.as_bytes()) {
            return Some(format!("{DPAPI_PREFIX}{}", bytes_to_hex(&enc)));
        }
    }
    Some(raw.to_string())
}

fn unprotect_stored_token(opt: Option<String>) -> Option<String> {
    let raw = opt?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(hex) = trimmed.strip_prefix(DPAPI_PREFIX) {
        #[cfg(target_os = "windows")]
        {
            let bytes = hex_to_bytes(hex)?;
            let plain = token_dpapi::unprotect(&bytes)?;
            let s = String::from_utf8(plain).ok()?;
            let s = s.trim();
            return if s.is_empty() { None } else { Some(s.to_string()) };
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = hex;
            return None;
        }
    }
    // Legacy plaintext token (pre-0.3.8) — transparently readable and auto-migrated on startup
    Some(trimmed.to_string())
}

#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
}

impl Storage {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        storage.init_schema()?;
        let _ = storage.migrate_plaintext_tokens();
        Ok(storage)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        storage.init_schema()?;
        let _ = storage.migrate_plaintext_tokens();
        Ok(storage)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS accounts (
                user_id TEXT PRIMARY KEY,
                login TEXT NOT NULL,
                display_name TEXT NOT NULL,
                avatar_url TEXT NOT NULL DEFAULT '',
                code_token TEXT,
                web_token TEXT
            );

            CREATE TABLE IF NOT EXISTS local_channel_follows (
                channel_login TEXT PRIMARY KEY,
                channel_id TEXT NOT NULL DEFAULT '',
                channel_name TEXT NOT NULL,
                avatar_url TEXT NOT NULL DEFAULT '',
                is_favorite INTEGER NOT NULL DEFAULT 0,
                notify_live INTEGER NOT NULL DEFAULT 1,
                added_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS local_game_follows (
                game_id TEXT PRIMARY KEY,
                game_name TEXT NOT NULL,
                box_art_url TEXT NOT NULL DEFAULT '',
                added_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS blacklist (
                kind TEXT NOT NULL, -- 'channel' | 'category'
                target TEXT NOT NULL,
                PRIMARY KEY (kind, target)
            );

            CREATE TABLE IF NOT EXISTS video_positions (
                video_id TEXT PRIMARY KEY,
                channel_login TEXT NOT NULL,
                title TEXT NOT NULL DEFAULT '',
                position_secs INTEGER NOT NULL,
                duration_secs INTEGER NOT NULL DEFAULT 0,
                is_sub_only INTEGER NOT NULL DEFAULT 0,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS bookmarks (
                id TEXT PRIMARY KEY,
                video_id TEXT NOT NULL,
                channel_login TEXT NOT NULL,
                title TEXT NOT NULL,
                position_secs INTEGER NOT NULL DEFAULT 0,
                created_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS recent_searches (
                query TEXT PRIMARY KEY,
                searched_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS streamer_volumes (
                channel_login TEXT PRIMARY KEY,
                volume_percent REAL NOT NULL
            );

            CREATE TABLE IF NOT EXISTS multistream_groups (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                channels_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS custom_proxies (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                region TEXT NOT NULL,
                url_template TEXT NOT NULL,
                priority INTEGER NOT NULL DEFAULT 100,
                enabled INTEGER NOT NULL DEFAULT 1,
                builtin INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS stream_proxies (
                id TEXT PRIMARY KEY,
                protocol TEXT NOT NULL,
                host TEXT NOT NULL,
                port INTEGER NOT NULL,
                username TEXT,
                password TEXT,
                enabled INTEGER NOT NULL DEFAULT 1
            );

            -- Stats (XtraPlus + Twitch Guard Dashboard)
            CREATE TABLE IF NOT EXISTS stats_totals (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                watch_time_ms INTEGER NOT NULL DEFAULT 0,
                bandwidth_bytes INTEGER NOT NULL DEFAULT 0,
                ads_blocked_breaks INTEGER NOT NULL DEFAULT 0,
                ad_pubs_blocked INTEGER NOT NULL DEFAULT 0,
                ads_blocked_ms INTEGER NOT NULL DEFAULT 0,
                chat_messages_sent INTEGER NOT NULL DEFAULT 0,
                streams_opened INTEGER NOT NULL DEFAULT 0,
                proxy_tests_run INTEGER NOT NULL DEFAULT 0,
                channel_points_claimed INTEGER NOT NULL DEFAULT 0,
                channel_points_chests INTEGER NOT NULL DEFAULT 0,
                dmca_audio_recovered_ms INTEGER NOT NULL DEFAULT 0
            );
            INSERT OR IGNORE INTO stats_totals (id) VALUES (1);

            CREATE TABLE IF NOT EXISTS stats_streamers (
                channel_login TEXT PRIMARY KEY,
                channel_name TEXT NOT NULL,
                watch_ms INTEGER NOT NULL DEFAULT 0,
                bandwidth_bytes INTEGER NOT NULL DEFAULT 0,
                messages_sent INTEGER NOT NULL DEFAULT 0,
                ads_blocked_breaks INTEGER NOT NULL DEFAULT 0,
                ad_pubs_blocked INTEGER NOT NULL DEFAULT 0,
                ads_blocked_ms INTEGER NOT NULL DEFAULT 0,
                main_proxy TEXT,
                last_seen_ms INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS stats_categories (
                game_name TEXT PRIMARY KEY,
                watch_ms INTEGER NOT NULL DEFAULT 0,
                last_seen_ms INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS stats_hourly (
                day_key TEXT NOT NULL,
                hour INTEGER NOT NULL,
                watch_ms INTEGER NOT NULL DEFAULT 0,
                bandwidth_bytes INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (day_key, hour)
            );

            CREATE TABLE IF NOT EXISTS stats_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL,
                duration_ms INTEGER NOT NULL,
                channel_login TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS stats_daily (
                day_key TEXT PRIMARY KEY,
                watch_ms INTEGER NOT NULL DEFAULT 0,
                bandwidth_bytes INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS stats_heatmap (
                weekday INTEGER NOT NULL,
                hour INTEGER NOT NULL,
                watch_ms INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (weekday, hour)
            );

            CREATE TABLE IF NOT EXISTS stats_ad_breaks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                channel_login TEXT NOT NULL,
                duration_ms INTEGER NOT NULL,
                pubs_count INTEGER NOT NULL DEFAULT 1,
                midroll INTEGER NOT NULL DEFAULT 1,
                engine TEXT NOT NULL,
                quality TEXT NOT NULL DEFAULT ''
            );

            CREATE TABLE IF NOT EXISTS stats_sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL,
                duration_ms INTEGER NOT NULL,
                channel_login TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS stats_proxies (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                region TEXT NOT NULL,
                usage_count INTEGER NOT NULL DEFAULT 0,
                success_count INTEGER NOT NULL DEFAULT 0,
                fail_count INTEGER NOT NULL DEFAULT 0,
                avg_latency_ms INTEGER NOT NULL DEFAULT 0,
                last_live_latency_ms INTEGER,
                score INTEGER NOT NULL DEFAULT 50,
                quarantined_until_ms INTEGER
            );

            CREATE TABLE IF NOT EXISTS app_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                timestamp_ms INTEGER NOT NULL,
                level TEXT NOT NULL,
                category TEXT NOT NULL,
                message TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS stats_sent_messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                channel_login TEXT NOT NULL,
                message TEXT NOT NULL,
                sent_at_ms INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_stats_sent_messages_ch_time
                ON stats_sent_messages (channel_login, sent_at_ms ASC, id ASC);
            ",
        )?;
        // Idempotent migration: distinguish explicit local follows from favorite-only pins
        let _ = conn.execute(
            "ALTER TABLE local_channel_follows ADD COLUMN local_only INTEGER NOT NULL DEFAULT 1",
            [],
        );
        Ok(())
    }

    // --- Accounts ---
    fn migrate_plaintext_tokens(&self) -> Result<()> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT user_id, code_token, web_token FROM accounts")?;
        let rows: Vec<(String, Option<String>, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);
        for (uid, ct, wt) in rows {
            let ct_needs = ct
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty() && !s.starts_with(DPAPI_PREFIX));
            let wt_needs = wt
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty() && !s.starts_with(DPAPI_PREFIX));
            if ct_needs || wt_needs {
                let new_ct = if ct_needs { protect_stored_token(&ct) } else { ct };
                let new_wt = if wt_needs { protect_stored_token(&wt) } else { wt };
                let _ = conn.execute(
                    "UPDATE accounts SET code_token = ?1, web_token = ?2 WHERE user_id = ?3",
                    params![new_ct, new_wt, uid],
                );
            }
        }
        Ok(())
    }

    pub fn upsert_account(&self, acc: &AccountInfo) -> Result<()> {
        let conn = self.conn.lock();
        let protected_code = protect_stored_token(&acc.code_token);
        let protected_web = protect_stored_token(&acc.web_token);
        conn.execute(
            "INSERT INTO accounts (user_id, login, display_name, avatar_url, code_token, web_token)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(user_id) DO UPDATE SET
               login=excluded.login,
               display_name=excluded.display_name,
               avatar_url=excluded.avatar_url,
               code_token=COALESCE(excluded.code_token, accounts.code_token),
               web_token=COALESCE(excluded.web_token, accounts.web_token)",
            params![
                acc.user_id,
                acc.login,
                acc.display_name,
                acc.avatar_url,
                protected_code,
                protected_web
            ],
        )?;
        Ok(())
    }

    pub fn list_accounts(&self) -> Result<Vec<AccountInfo>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT user_id, login, display_name, avatar_url, code_token, web_token FROM accounts",
        )?;
        let rows = stmt
            .query_map([], |r| {
                let raw_code: Option<String> = r.get(4)?;
                let raw_web: Option<String> = r.get(5)?;
                Ok(AccountInfo {
                    user_id: r.get(0)?,
                    login: r.get(1)?,
                    display_name: r.get(2)?,
                    avatar_url: r.get(3)?,
                    code_token: unprotect_stored_token(raw_code),
                    web_token: unprotect_stored_token(raw_web),
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn update_account_avatar(&self, user_id: &str, display_name: &str, avatar_url: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE accounts SET display_name = ?1, avatar_url = ?2 WHERE user_id = ?3",
            params![display_name, avatar_url, user_id],
        )?;
        Ok(())
    }

    pub fn clear_account_token(&self, user_id: &str, kind: &str) -> Result<()> {
        let conn = self.conn.lock();
        match kind {
            "web" => conn.execute("UPDATE accounts SET web_token = NULL WHERE user_id = ?1", params![user_id])?,
            "code" => conn.execute("UPDATE accounts SET code_token = NULL WHERE user_id = ?1", params![user_id])?,
            _ => conn.execute("DELETE FROM accounts WHERE user_id = ?1", params![user_id])?,
        };
        // Remove account if both tokens are cleared
        conn.execute(
            "DELETE FROM accounts WHERE user_id = ?1 AND web_token IS NULL AND code_token IS NULL",
            params![user_id],
        )?;
        Ok(())
    }

    // --- Local Follows & Favorites ---
    pub fn follow_channel_local(
        &self,
        login: &str,
        channel_id: &str,
        name: &str,
        avatar_url: &str,
    ) -> Result<()> {
        let conn = self.conn.lock();
        let now = Utc::now().timestamp_millis();
        conn.execute(
            "INSERT INTO local_channel_follows (channel_login, channel_id, channel_name, avatar_url, local_only, added_at_ms)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)
             ON CONFLICT(channel_login) DO UPDATE SET
               channel_id = CASE WHEN excluded.channel_id != '' THEN excluded.channel_id ELSE local_channel_follows.channel_id END,
               channel_name = CASE WHEN excluded.channel_name != '' THEN excluded.channel_name ELSE local_channel_follows.channel_name END,
               avatar_url = CASE WHEN excluded.avatar_url != '' THEN excluded.avatar_url ELSE local_channel_follows.avatar_url END,
               local_only = 1",
            params![login.to_lowercase(), channel_id, name, avatar_url, now],
        )?;
        Ok(())
    }

    pub fn unfollow_channel_local(&self, login: &str) -> Result<()> {
        let conn = self.conn.lock();
        let lower = login.to_lowercase();
        let is_fav: i64 = conn
            .query_row(
                "SELECT is_favorite FROM local_channel_follows WHERE channel_login = ?1",
                params![&lower],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if is_fav != 0 {
            conn.execute(
                "UPDATE local_channel_follows SET local_only = 0 WHERE channel_login = ?1",
                params![&lower],
            )?;
        } else {
            conn.execute(
                "DELETE FROM local_channel_follows WHERE channel_login = ?1",
                params![&lower],
            )?;
        }
        Ok(())
    }

    pub fn toggle_favorite_channel(&self, login: &str) -> Result<bool> {
        let conn = self.conn.lock();
        let lower = login.to_lowercase();
        let current: Option<i64> = conn
            .query_row(
                "SELECT is_favorite FROM local_channel_follows WHERE channel_login = ?1",
                params![&lower],
                |r| r.get(0),
            )
            .ok();
        let next = match current {
            Some(v) => if v == 0 { 1 } else { 0 },
            None => {
                let now = Utc::now().timestamp_millis();
                conn.execute(
                    "INSERT INTO local_channel_follows (channel_login, channel_name, is_favorite, local_only, added_at_ms) VALUES (?1, ?2, 1, 0, ?3)",
                    params![&lower, login, now],
                )?;
                return Ok(true);
            }
        };
        conn.execute(
            "UPDATE local_channel_follows SET is_favorite = ?1 WHERE channel_login = ?2",
            params![next, &lower],
        )?;
        Ok(next == 1)
    }

    pub fn list_local_follows(&self) -> Result<Vec<(String, String, bool)>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT channel_login, channel_name, is_favorite FROM local_channel_follows ORDER BY is_favorite DESC, channel_name ASC",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn list_local_follows_detailed(&self) -> Result<Vec<(String, String, String, bool, bool)>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT channel_login, channel_name, avatar_url, is_favorite, local_only FROM local_channel_follows ORDER BY is_favorite DESC, channel_name ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, i64>(3)? != 0,
                    r.get::<_, i64>(4)? != 0,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn is_local_only_follow(&self, login: &str) -> bool {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT local_only FROM local_channel_follows WHERE channel_login = ?1",
            params![login.to_lowercase()],
            |r| r.get::<_, i64>(0),
        )
        .map(|v| v != 0)
        .unwrap_or(false)
    }

    // --- Per-streamer Volume (Twitch Guard) ---
    pub fn get_streamer_volume(&self, login: &str) -> Option<f64> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT volume_percent FROM streamer_volumes WHERE channel_login = ?1",
            params![login.to_lowercase()],
            |r| r.get(0),
        )
        .ok()
    }

    pub fn set_streamer_volume(&self, login: &str, volume: f64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO streamer_volumes (channel_login, volume_percent) VALUES (?1, ?2)
             ON CONFLICT(channel_login) DO UPDATE SET volume_percent=excluded.volume_percent",
            params![login.to_lowercase(), volume],
        )?;
        Ok(())
    }

    // --- Multi-Stream Groups ---
    pub fn save_multistream_group(&self, group: &MultiStreamGroup) -> Result<()> {
        let conn = self.conn.lock();
        let json = serde_json::to_string(&group.channel_logins)?;
        conn.execute(
            "INSERT INTO multistream_groups (id, label, channels_json) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET label=excluded.label, channels_json=excluded.channels_json",
            params![group.id, group.label, json],
        )?;
        Ok(())
    }

    pub fn list_multistream_groups(&self) -> Result<Vec<MultiStreamGroup>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT id, label, channels_json FROM multistream_groups")?;
        let rows = stmt
            .query_map([], |r| {
                let json: String = r.get(2)?;
                let channels: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
                Ok(MultiStreamGroup {
                    id: r.get(0)?,
                    label: r.get(1)?,
                    channel_logins: channels,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn delete_multistream_group(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM multistream_groups WHERE id = ?1", params![id])?;
        Ok(())
    }

    // --- Statistics Recording (Low-overhead incremental updates) ---
    pub fn record_category_watch_ms(&self, game_name: &str, delta_ms: u64) -> Result<()> {
        let clean = game_name.trim();
        if clean.is_empty() || delta_ms == 0 || clean.eq_ignore_ascii_case("vod") {
            return Ok(());
        }
        let now_ms = Utc::now().timestamp_millis();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO stats_categories (game_name, watch_ms, last_seen_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(game_name) DO UPDATE SET
               watch_ms = stats_categories.watch_ms + excluded.watch_ms,
               last_seen_ms = excluded.last_seen_ms",
            params![clean, delta_ms as i64, now_ms],
        )?;
        Ok(())
    }

    pub fn record_watch_tick(
        &self,
        channel_login: &str,
        channel_name: &str,
        delta_ms: u64,
        delta_bytes: u64,
        proxy_name: Option<&str>,
        game_name: Option<&str>,
    ) -> Result<()> {
        if delta_ms == 0 && delta_bytes == 0 {
            return Ok(());
        }
        let now_local = Local::now();
        let now_ms = Utc::now().timestamp_millis();
        let day_key = now_local.format("%Y-%m-%d").to_string();
        let weekday = now_local.weekday().num_days_from_monday() as i64;
        let hour = now_local.hour() as i64;
        let login = channel_login.to_lowercase();

        let conn = self.conn.lock();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE stats_totals SET watch_time_ms = watch_time_ms + ?1, bandwidth_bytes = bandwidth_bytes + ?2 WHERE id = 1",
            params![delta_ms as i64, delta_bytes as i64],
        )?;
        tx.execute(
            "INSERT INTO stats_streamers (channel_login, channel_name, watch_ms, bandwidth_bytes, main_proxy, last_seen_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(channel_login) DO UPDATE SET
               channel_name = excluded.channel_name,
               watch_ms = stats_streamers.watch_ms + excluded.watch_ms,
               bandwidth_bytes = stats_streamers.bandwidth_bytes + excluded.bandwidth_bytes,
               main_proxy = COALESCE(excluded.main_proxy, stats_streamers.main_proxy),
               last_seen_ms = excluded.last_seen_ms",
            params![login, channel_name, delta_ms as i64, delta_bytes as i64, proxy_name, now_ms],
        )?;
        tx.execute(
            "INSERT INTO stats_daily (day_key, watch_ms, bandwidth_bytes) VALUES (?1, ?2, ?3)
             ON CONFLICT(day_key) DO UPDATE SET
               watch_ms = stats_daily.watch_ms + excluded.watch_ms,
               bandwidth_bytes = stats_daily.bandwidth_bytes + excluded.bandwidth_bytes",
            params![day_key, delta_ms as i64, delta_bytes as i64],
        )?;
        tx.execute(
            "INSERT INTO stats_hourly (day_key, hour, watch_ms, bandwidth_bytes) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(day_key, hour) DO UPDATE SET
               watch_ms = stats_hourly.watch_ms + excluded.watch_ms,
               bandwidth_bytes = stats_hourly.bandwidth_bytes + excluded.bandwidth_bytes",
            params![day_key, hour, delta_ms as i64, delta_bytes as i64],
        )?;
        tx.execute(
            "INSERT INTO stats_heatmap (weekday, hour, watch_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(weekday, hour) DO UPDATE SET watch_ms = stats_heatmap.watch_ms + excluded.watch_ms",
            params![weekday, hour, delta_ms as i64],
        )?;

        if let Some(raw_game) = game_name {
            let clean_game = raw_game.trim();
            if !clean_game.is_empty() && delta_ms > 0 && !clean_game.eq_ignore_ascii_case("vod") {
                tx.execute(
                    "INSERT INTO stats_categories (game_name, watch_ms, last_seen_ms)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(game_name) DO UPDATE SET
                       watch_ms = stats_categories.watch_ms + excluded.watch_ms,
                       last_seen_ms = excluded.last_seen_ms",
                    params![clean_game, delta_ms as i64, now_ms],
                )?;
            }
        }

        // Maintain continuous watch sessions (extend last session if < 5 min gap)
        let last_sess: Option<(i64, i64)> = tx
            .query_row(
                "SELECT id, end_ms FROM stats_sessions ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        if let Some((sid, last_end)) = last_sess {
            if (now_ms - last_end).abs() <= 5 * 60 * 1000 {
                let _ = tx.execute(
                    "UPDATE stats_sessions SET end_ms = ?1, duration_ms = duration_ms + ?2, channel_login = ?3 WHERE id = ?4",
                    params![now_ms, delta_ms as i64, &login, sid],
                );
            } else {
                let _ = tx.execute(
                    "INSERT INTO stats_sessions (start_ms, end_ms, duration_ms, channel_login) VALUES (?1, ?2, ?3, ?4)",
                    params![now_ms - delta_ms as i64, now_ms, delta_ms as i64, &login],
                );
            }
        } else {
            let _ = tx.execute(
                "INSERT INTO stats_sessions (start_ms, end_ms, duration_ms, channel_login) VALUES (?1, ?2, ?3, ?4)",
                params![now_ms - delta_ms as i64, now_ms, delta_ms as i64, &login],
            );
        }
        tx.commit()?;
        Ok(())
    }

    pub fn record_stream_opened(&self, channel_login: &str, channel_name: &str) -> Result<()> {
        let now_ms = Utc::now().timestamp_millis();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE stats_totals SET streams_opened = streams_opened + 1 WHERE id = 1",
            [],
        )?;
        conn.execute(
            "INSERT INTO stats_streamers (channel_login, channel_name, last_seen_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(channel_login) DO UPDATE SET channel_name=excluded.channel_name, last_seen_ms=excluded.last_seen_ms",
            params![channel_login.to_lowercase(), channel_name, now_ms],
        )?;
        Ok(())
    }

    pub fn record_ad_break(&self, rec: &AdBreakRecord) -> Result<()> {
        let login = rec.channel_login.to_lowercase();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO stats_ad_breaks (timestamp_ms, channel_login, duration_ms, pubs_count, midroll, engine, quality)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                rec.timestamp_ms,
                &login,
                rec.duration_ms as i64,
                rec.pubs_count as i64,
                if rec.midroll { 1 } else { 0 },
                &rec.engine,
                &rec.quality
            ],
        )?;
        conn.execute(
            "UPDATE stats_totals SET
               ads_blocked_breaks = ads_blocked_breaks + 1,
               ad_pubs_blocked = ad_pubs_blocked + ?1,
               ads_blocked_ms = ads_blocked_ms + ?2
             WHERE id = 1",
            params![rec.pubs_count as i64, rec.duration_ms as i64],
        )?;
        conn.execute(
            "INSERT INTO stats_streamers (channel_login, channel_name, ads_blocked_breaks, ad_pubs_blocked, ads_blocked_ms, last_seen_ms)
             VALUES (?1, ?1, 1, ?2, ?3, ?4)
             ON CONFLICT(channel_login) DO UPDATE SET
               ads_blocked_breaks = stats_streamers.ads_blocked_breaks + 1,
               ad_pubs_blocked = stats_streamers.ad_pubs_blocked + excluded.ad_pubs_blocked,
               ads_blocked_ms = stats_streamers.ads_blocked_ms + excluded.ads_blocked_ms,
               last_seen_ms = excluded.last_seen_ms",
            params![&login, rec.pubs_count as i64, rec.duration_ms as i64, rec.timestamp_ms],
        )?;
        Ok(())
    }

    pub fn record_chat_message_sent(&self, channel_login: &str, message: Option<&str>) -> Result<()> {
        let now_ms = Utc::now().timestamp_millis();
        let login = channel_login.to_lowercase();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE stats_totals SET chat_messages_sent = chat_messages_sent + 1 WHERE id = 1",
            [],
        )?;
        conn.execute(
            "INSERT INTO stats_streamers (channel_login, channel_name, messages_sent, last_seen_ms) VALUES (?1, ?1, 1, ?2)
             ON CONFLICT(channel_login) DO UPDATE SET messages_sent = stats_streamers.messages_sent + 1, last_seen_ms = excluded.last_seen_ms",
            params![login, now_ms],
        )?;
        if let Some(raw_msg) = message {
            let trimmed = raw_msg.trim();
            if !trimmed.is_empty() {
                conn.execute(
                    "INSERT INTO stats_sent_messages (channel_login, message, sent_at_ms) VALUES (?1, ?2, ?3)",
                    params![login, trimmed, now_ms],
                )?;
            }
        }
        Ok(())
    }

    pub fn list_sent_messages_for_channel(
        &self,
        channel_login: &str,
        limit: usize,
    ) -> Result<Vec<xtra_core::stats::SentChatMessage>> {
        let login = channel_login.to_lowercase();
        let capped = limit.clamp(1, 5000) as i64;
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, channel_login, message, sent_at_ms FROM (
                SELECT id, channel_login, message, sent_at_ms
                FROM stats_sent_messages
                WHERE channel_login = ?1
                ORDER BY sent_at_ms DESC, id DESC
                LIMIT ?2
             ) ORDER BY sent_at_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![login, capped], |r| {
            Ok(xtra_core::stats::SentChatMessage {
                id: r.get(0)?,
                channel_login: r.get(1)?,
                message: r.get(2)?,
                sent_at_ms: r.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn clear_sent_messages_for_channel(&self, channel_login: &str) -> Result<usize> {
        let login = channel_login.to_lowercase();
        let conn = self.conn.lock();
        let deleted = conn.execute(
            "DELETE FROM stats_sent_messages WHERE channel_login = ?1",
            params![login],
        )?;
        Ok(deleted)
    }

    pub fn delete_sent_message_by_id(&self, id: i64) -> Result<usize> {
        let conn = self.conn.lock();
        let deleted = conn.execute("DELETE FROM stats_sent_messages WHERE id = ?1", params![id])?;
        Ok(deleted)
    }

    pub fn record_channel_points_chest_claimed(&self, points: u64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE stats_totals
             SET channel_points_chests = channel_points_chests + 1,
                 channel_points_claimed = channel_points_claimed + ?1
             WHERE id = 1",
            params![points as i64],
        )?;
        Ok(())
    }

    pub fn append_log(&self, level: &str, category: &str, message: &str) -> Result<()> {
        let now_ms = Utc::now().timestamp_millis();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO app_logs (timestamp_ms, level, category, message) VALUES (?1, ?2, ?3, ?4)",
            params![now_ms, level, category, message],
        )?;
        // Keep bounded log table (last 500 entries)
        conn.execute(
            "DELETE FROM app_logs WHERE id NOT IN (SELECT id FROM app_logs ORDER BY id DESC LIMIT 500)",
            [],
        )?;
        Ok(())
    }

    pub fn load_dashboard_snapshot(&self) -> Result<StatsDashboardSnapshot> {
        let conn = self.conn.lock();
        let totals = conn.query_row(
            "SELECT watch_time_ms, bandwidth_bytes, ads_blocked_breaks, ad_pubs_blocked,
                    ads_blocked_ms, chat_messages_sent, streams_opened, proxy_tests_run,
                    channel_points_claimed, channel_points_chests, dmca_audio_recovered_ms
             FROM stats_totals WHERE id = 1",
            [],
            |r| {
                Ok(StatsTotals {
                    watch_time_ms: r.get::<_, i64>(0)? as u64,
                    bandwidth_bytes: r.get::<_, i64>(1)? as u64,
                    ads_blocked_breaks: r.get::<_, i64>(2)? as u64,
                    ad_pubs_blocked: r.get::<_, i64>(3)? as u64,
                    ads_blocked_ms: r.get::<_, i64>(4)? as u64,
                    chat_messages_sent: r.get::<_, i64>(5)? as u64,
                    streams_opened: r.get::<_, i64>(6)? as u64,
                    proxy_tests_run: r.get::<_, i64>(7)? as u64,
                    direct_playbacks_7d: 0,
                    channel_points_claimed: r.get::<_, i64>(8)? as u64,
                    channel_points_chests: r.get::<_, i64>(9)? as u64,
                    dmca_audio_recovered_ms: r.get::<_, i64>(10)? as u64,
                })
            },
        )?;

        let mut streamers = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT channel_login, channel_name, watch_ms, bandwidth_bytes, messages_sent,
                        ads_blocked_breaks, ad_pubs_blocked, ads_blocked_ms, main_proxy, last_seen_ms
                 FROM stats_streamers ORDER BY watch_ms DESC LIMIT 100",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(StreamerStats {
                    channel_login: r.get(0)?,
                    channel_name: r.get(1)?,
                    watch_ms: r.get::<_, i64>(2)? as u64,
                    bandwidth_bytes: r.get::<_, i64>(3)? as u64,
                    messages_sent: r.get::<_, i64>(4)? as u64,
                    ads_blocked_breaks: r.get::<_, i64>(5)? as u64,
                    ad_pubs_blocked: r.get::<_, i64>(6)? as u64,
                    ads_blocked_ms: r.get::<_, i64>(7)? as u64,
                    main_proxy: r.get(8)?,
                    last_seen_ms: r.get(9)?,
                })
            })?;
            for row in rows {
                streamers.push(row?);
            }
        }

        let mut daily_watch_ms = BTreeMap::new();
        let mut daily_bandwidth_bytes = BTreeMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT day_key, watch_ms, bandwidth_bytes FROM stats_daily ORDER BY day_key DESC LIMIT 400",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?;
            for row in rows {
                let (k, w, b) = row?;
                daily_watch_ms.insert(k.clone(), w);
                daily_bandwidth_bytes.insert(k, b);
            }
        }

        let mut heatmap = [[0u64; 24]; 7];
        {
            let mut stmt = conn.prepare("SELECT weekday, hour, watch_ms FROM stats_heatmap")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)? as usize,
                    r.get::<_, i64>(1)? as usize,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?;
            for row in rows {
                let (d, h, ms) = row?;
                if d < 7 && h < 24 {
                    heatmap[d][h] = ms;
                }
            }
        }

        let mut recent_ad_breaks = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT timestamp_ms, channel_login, duration_ms, pubs_count, midroll, engine, quality
                 FROM stats_ad_breaks ORDER BY timestamp_ms DESC LIMIT 40",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(AdBreakRecord {
                    timestamp_ms: r.get(0)?,
                    channel_login: r.get(1)?,
                    duration_ms: r.get::<_, i64>(2)? as u64,
                    pubs_count: r.get::<_, i64>(3)? as u32,
                    midroll: r.get::<_, i64>(4)? != 0,
                    engine: r.get(5)?,
                    quality: r.get(6)?,
                })
            })?;
            for row in rows {
                recent_ad_breaks.push(row?);
            }
        }

        let mut recent_logs = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT timestamp_ms, level, category, message FROM app_logs ORDER BY id DESC LIMIT 150",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(AppLogEntry {
                    timestamp_ms: r.get(0)?,
                    level: r.get(1)?,
                    category: r.get(2)?,
                    message: r.get(3)?,
                })
            })?;
            for row in rows {
                recent_logs.push(row?);
            }
        }

        let today_key = Local::now().format("%Y-%m-%d").to_string();
        let mut hourly_watch_ms = [0u64; 24];
        let mut hourly_bandwidth_bytes = [0u64; 24];
        {
            let mut stmt = conn.prepare(
                "SELECT hour, watch_ms, bandwidth_bytes FROM stats_hourly WHERE day_key = ?1",
            )?;
            let rows = stmt.query_map(params![today_key], |r| {
                Ok((
                    r.get::<_, i64>(0)? as usize,
                    r.get::<_, i64>(1)? as u64,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?;
            for row in rows {
                let (h, w, b) = row?;
                if h < 24 {
                    hourly_watch_ms[h] = w;
                    hourly_bandwidth_bytes[h] = b;
                }
            }
        }

        let mut recent_sessions = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT start_ms, end_ms, duration_ms, channel_login FROM stats_sessions ORDER BY end_ms DESC LIMIT 45",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok(WatchSession {
                    start_ms: r.get(0)?,
                    end_ms: r.get(1)?,
                    duration_ms: r.get::<_, i64>(2)? as u64,
                    channel_login: r.get(3)?,
                })
            })?;
            for row in rows {
                recent_sessions.push(row?);
            }
        }
        let longest_session = conn
            .query_row(
                "SELECT start_ms, end_ms, duration_ms, channel_login FROM stats_sessions ORDER BY duration_ms DESC LIMIT 1",
                [],
                |r| {
                    Ok(WatchSession {
                        start_ms: r.get(0)?,
                        end_ms: r.get(1)?,
                        duration_ms: r.get::<_, i64>(2)? as u64,
                        channel_login: r.get(3)?,
                    })
                },
            )
            .ok();

        let current_streak_days = compute_streak_days(&daily_watch_ms);

        let mut categories = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT game_name, watch_ms, last_seen_ms FROM stats_categories ORDER BY watch_ms DESC LIMIT 20",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok(xtra_core::stats::CategoryStats {
                    game_name: r.get(0)?,
                    watch_ms: r.get::<_, i64>(1)? as u64,
                    last_seen_ms: r.get(2)?,
                })
            }) {
                for row in rows.flatten() {
                    categories.push(row);
                }
            }
        }

        // Option B: zero synthetic/placeholder proxy stats
        let proxies = Vec::new();

        Ok(StatsDashboardSnapshot {
            totals,
            streamers,
            categories,
            proxies,
            recent_ad_breaks,
            recent_sessions,
            daily_watch_ms,
            daily_bandwidth_bytes,
            hourly_watch_ms,
            hourly_bandwidth_bytes,
            heatmap,
            longest_session,
            current_streak_days,
            recent_logs,
        })
    }

    pub fn reset_stats(&self) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute_batch(
            "
            UPDATE stats_totals SET
                watch_time_ms = 0, bandwidth_bytes = 0, ads_blocked_breaks = 0,
                ad_pubs_blocked = 0, ads_blocked_ms = 0, chat_messages_sent = 0,
                streams_opened = 0, proxy_tests_run = 0, channel_points_claimed = 0,
                channel_points_chests = 0, dmca_audio_recovered_ms = 0
            WHERE id = 1;
            DELETE FROM stats_streamers;
            DELETE FROM stats_categories;
            DELETE FROM stats_daily;
            DELETE FROM stats_hourly;
            DELETE FROM stats_heatmap;
            DELETE FROM stats_ad_breaks;
            DELETE FROM stats_sessions;
            DELETE FROM stats_sent_messages;
            DELETE FROM app_logs;
            ",
        )?;
        Ok(())
    }

    pub fn list_all_streamer_volumes(&self) -> Result<BTreeMap<String, f64>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare("SELECT channel_login, volume_percent FROM streamer_volumes")?;
        let mut map = BTreeMap::new();
        for r in stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, f64>(1)?)))? {
            if let Ok((k, v)) = r {
                map.insert(k, v);
            }
        }
        Ok(map)
    }

    pub fn export_stats_json(&self) -> Result<String> {
        let snap = self.load_dashboard_snapshot()?;
        Ok(serde_json::to_string_pretty(&snap)?)
    }

    /// Merge-safe restore of a stats backup JSON (keeps max/cumulative values without wiping current data).
    pub fn import_stats_json(&self, raw_json: &str) -> Result<usize> {
        let snap: StatsDashboardSnapshot = serde_json::from_str(raw_json)?;
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE stats_totals SET
                watch_time_ms = MAX(watch_time_ms, ?1),
                bandwidth_bytes = MAX(bandwidth_bytes, ?2),
                ads_blocked_breaks = MAX(ads_blocked_breaks, ?3),
                ad_pubs_blocked = MAX(ad_pubs_blocked, ?4),
                ads_blocked_ms = MAX(ads_blocked_ms, ?5),
                chat_messages_sent = MAX(chat_messages_sent, ?6),
                streams_opened = MAX(streams_opened, ?7),
                channel_points_claimed = MAX(channel_points_claimed, ?8),
                channel_points_chests = MAX(channel_points_chests, ?9)
             WHERE id = 1",
            params![
                snap.totals.watch_time_ms as i64,
                snap.totals.bandwidth_bytes as i64,
                snap.totals.ads_blocked_breaks as i64,
                snap.totals.ad_pubs_blocked as i64,
                snap.totals.ads_blocked_ms as i64,
                snap.totals.chat_messages_sent as i64,
                snap.totals.streams_opened as i64,
                snap.totals.channel_points_claimed as i64,
                snap.totals.channel_points_chests as i64,
            ],
        )?;
        let mut merged = 0usize;
        for s in &snap.streamers {
            conn.execute(
                "INSERT INTO stats_streamers (channel_login, channel_name, watch_ms, bandwidth_bytes, messages_sent, ads_blocked_breaks, ad_pubs_blocked, ads_blocked_ms, main_proxy, last_seen_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(channel_login) DO UPDATE SET
                   watch_ms = MAX(stats_streamers.watch_ms, excluded.watch_ms),
                   bandwidth_bytes = MAX(stats_streamers.bandwidth_bytes, excluded.bandwidth_bytes),
                   messages_sent = MAX(stats_streamers.messages_sent, excluded.messages_sent),
                   ads_blocked_breaks = MAX(stats_streamers.ads_blocked_breaks, excluded.ads_blocked_breaks),
                   ad_pubs_blocked = MAX(stats_streamers.ad_pubs_blocked, excluded.ad_pubs_blocked),
                   ads_blocked_ms = MAX(stats_streamers.ads_blocked_ms, excluded.ads_blocked_ms),
                   last_seen_ms = MAX(stats_streamers.last_seen_ms, excluded.last_seen_ms)",
                params![
                    s.channel_login.to_lowercase(),
                    s.channel_name,
                    s.watch_ms as i64,
                    s.bandwidth_bytes as i64,
                    s.messages_sent as i64,
                    s.ads_blocked_breaks as i64,
                    s.ad_pubs_blocked as i64,
                    s.ads_blocked_ms as i64,
                    s.main_proxy,
                    s.last_seen_ms,
                ],
            )?;
            merged += 1;
        }
        for (day, w) in &snap.daily_watch_ms {
            let b = snap.daily_bandwidth_bytes.get(day).copied().unwrap_or(0);
            conn.execute(
                "INSERT INTO stats_daily (day_key, watch_ms, bandwidth_bytes) VALUES (?1, ?2, ?3)
                 ON CONFLICT(day_key) DO UPDATE SET
                   watch_ms = MAX(stats_daily.watch_ms, excluded.watch_ms),
                   bandwidth_bytes = MAX(stats_daily.bandwidth_bytes, excluded.bandwidth_bytes)",
                params![day, *w as i64, b as i64],
            )?;
        }
        for (d, row) in snap.heatmap.iter().enumerate() {
            for (h, val) in row.iter().enumerate() {
                if *val > 0 {
                    conn.execute(
                        "INSERT INTO stats_heatmap (weekday, hour, watch_ms) VALUES (?1, ?2, ?3)
                         ON CONFLICT(weekday, hour) DO UPDATE SET watch_ms = MAX(stats_heatmap.watch_ms, excluded.watch_ms)",
                        params![d as i64, h as i64, *val as i64],
                    )?;
                }
            }
        }
        Ok(merged)
    }
}

fn compute_streak_days(daily: &BTreeMap<String, u64>) -> u32 {
    let mut streak = 0u32;
    let mut day = Local::now().date_naive();
    loop {
        let key = day.format("%Y-%m-%d").to_string();
        if daily.get(&key).copied().unwrap_or(0) > 0 {
            streak += 1;
            if let Some(prev) = day.pred_opt() {
                day = prev;
            } else {
                break;
            }
        } else {
            break;
        }
    }
    streak
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_roundtrip_stats_and_follows() {
        let st = Storage::open_in_memory().unwrap();
        st.follow_channel_local("Kamet0", "27115917", "Kamet0", "").unwrap();
        assert!(st.toggle_favorite_channel("kamet0").unwrap());
        let follows = st.list_local_follows().unwrap();
        assert_eq!(follows.len(), 1);
        assert!(follows[0].2);

        st.record_stream_opened("kamet0", "Kamet0").unwrap();
        st.record_watch_tick("kamet0", "Kamet0", 60_000, 45_000_000, Some("Swap+"), Some("Just Chatting")).unwrap();
        st.record_ad_break(&AdBreakRecord {
            timestamp_ms: Utc::now().timestamp_millis(),
            channel_login: "kamet0".into(),
            duration_ms: 30_000,
            pubs_count: 2,
            midroll: true,
            engine: "Swap+".into(),
            quality: "1080p60".into(),
        })
        .unwrap();
        st.record_chat_message_sent("kamet0", Some("Premier message")).unwrap();
        st.record_chat_message_sent("kamet0", Some("Deuxième message")).unwrap();
        st.record_channel_points_chest_claimed(50).unwrap();

        let snap = st.load_dashboard_snapshot().unwrap();
        assert_eq!(snap.totals.watch_time_ms, 60_000);
        assert_eq!(snap.totals.bandwidth_bytes, 45_000_000);
        assert_eq!(snap.totals.ads_blocked_breaks, 1);
        assert_eq!(snap.totals.ad_pubs_blocked, 2);
        assert_eq!(snap.totals.chat_messages_sent, 2);
        assert_eq!(snap.totals.channel_points_chests, 1);
        assert_eq!(snap.totals.channel_points_claimed, 50);
        assert_eq!(snap.current_streak_days, 1);
        assert_eq!(snap.streamers[0].channel_login, "kamet0");
        assert_eq!(snap.categories[0].game_name, "Just Chatting");
        assert_eq!(snap.categories[0].watch_ms, 60_000);

        let msgs = st.list_sent_messages_for_channel("kamet0", 100).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].message, "Premier message");
        assert_eq!(msgs[1].message, "Deuxième message");
        assert_eq!(st.clear_sent_messages_for_channel("kamet0").unwrap(), 2);
        assert!(st.list_sent_messages_for_channel("kamet0", 100).unwrap().is_empty());
    }

    #[test]
    fn dpapi_encrypts_tokens_at_rest_and_migrates_legacy_plaintext() {
        let st = Storage::open_in_memory().unwrap();
        st.upsert_account(&AccountInfo {
            user_id: "42".into(),
            login: "tester".into(),
            display_name: "Tester".into(),
            avatar_url: String::new(),
            code_token: Some("secret_code_tok_123".into()),
            web_token: Some("secret_web_tok_456".into()),
        })
        .unwrap();

        #[cfg(target_os = "windows")]
        {
            let conn = st.conn.lock();
            let (raw_code, raw_web): (Option<String>, Option<String>) = conn
                .query_row(
                    "SELECT code_token, web_token FROM accounts WHERE user_id = '42'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert!(raw_code.as_deref().unwrap().starts_with(DPAPI_PREFIX));
            assert!(raw_web.as_deref().unwrap().starts_with(DPAPI_PREFIX));
            assert!(!raw_code.as_deref().unwrap().contains("secret_code_tok_123"));
            assert!(!raw_web.as_deref().unwrap().contains("secret_web_tok_456"));
            // Simulate legacy plaintext row and verify seamless auto-migration
            conn.execute(
                "INSERT INTO accounts (user_id, login, display_name, avatar_url, code_token, web_token) VALUES ('99', 'legacy', 'Legacy', '', 'plain_code_legacy', 'plain_web_legacy')",
                [],
            )
            .unwrap();
            drop(conn);
            st.migrate_plaintext_tokens().unwrap();
            let conn = st.conn.lock();
            let (mig_code, mig_web): (Option<String>, Option<String>) = conn
                .query_row(
                    "SELECT code_token, web_token FROM accounts WHERE user_id = '99'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert!(mig_code.as_deref().unwrap().starts_with(DPAPI_PREFIX));
            assert!(mig_web.as_deref().unwrap().starts_with(DPAPI_PREFIX));
        }

        let accs = st.list_accounts().unwrap();
        let a42 = accs.iter().find(|a| a.user_id == "42").unwrap();
        assert_eq!(a42.code_token.as_deref(), Some("secret_code_tok_123"));
        assert_eq!(a42.web_token.as_deref(), Some("secret_web_tok_456"));
        #[cfg(target_os = "windows")]
        {
            let a99 = accs.iter().find(|a| a.user_id == "99").unwrap();
            assert_eq!(a99.code_token.as_deref(), Some("plain_code_legacy"));
            assert_eq!(a99.web_token.as_deref(), Some("plain_web_legacy"));
        }
    }
}
