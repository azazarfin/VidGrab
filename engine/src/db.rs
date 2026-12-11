//! Durable SQLite store (Schema 11 compatible) for settings, downloads, events, and idempotency receipts.

use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const SCHEMA_VERSION: i32 = 11;
pub const MAX_EVENT_HISTORY: i64 = 512;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SettingsValues {
    pub download_dir: String,
    pub max_concurrent: i64,
    pub default_format: String,
    pub default_quality: String,
    pub filename_template: String,
    pub speed_limit: i64,
    pub auto_update_ytdlp: bool,
    pub sponsorblock_enabled: bool,
    pub sponsorblock_categories: Vec<String>,
    pub sponsorblock_mode: String,
    pub postprocess_codec: String,
    pub postprocess_normalize_audio: bool,
    pub custom_ytdlp_args: String,
    pub download_threads: i64,
    pub gpu_accelerated_conversion: bool,
    pub max_retries: i64,
    pub transliterate_bangla_filenames: bool,
}

impl SettingsValues {
    pub fn defaults(download_dir: &Path) -> Self {
        Self {
            download_dir: download_dir.to_string_lossy().into_owned(),
            max_concurrent: 3,
            default_format: "bestvideo+bestaudio/best".to_owned(),
            default_quality: "1080".to_owned(),
            filename_template: "%(title)s.%(ext)s".to_owned(),
            speed_limit: 0,
            auto_update_ytdlp: false,
            sponsorblock_enabled: false,
            sponsorblock_categories: vec![
                "sponsor".into(),
                "intro".into(),
                "outro".into(),
                "selfpromo".into(),
                "interaction".into(),
                "music_offtopic".into(),
            ],
            sponsorblock_mode: "remove".to_owned(),
            postprocess_codec: "none".to_owned(),
            postprocess_normalize_audio: false,
            custom_ytdlp_args: String::new(),
            download_threads: 4,
            gpu_accelerated_conversion: false,
            max_retries: 3,
            transliterate_bangla_filenames: true,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.download_dir.trim().is_empty() {
            return Err("download_dir must not be empty".into());
        }
        if !(1..=10).contains(&self.max_concurrent) {
            return Err("max_concurrent must be between 1 and 10".into());
        }
        if !(1..=32).contains(&self.download_threads) {
            return Err("download_threads must be between 1 and 32".into());
        }
        if !(0..=10).contains(&self.max_retries) {
            return Err("max_retries must be between 0 and 10".into());
        }
        if self.speed_limit < 0 {
            return Err("speed_limit must be >= 0".into());
        }
        if !matches!(self.postprocess_codec.as_str(), "none" | "mp4" | "mkv" | "webm") {
            return Err("Unsupported postprocess_codec".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SettingsSnapshot {
    pub revision: u64,
    pub values: SettingsValues,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobRecord {
    pub id: String,
    pub url: String,
    pub revision: u64,
    pub title: Option<String>,
    pub status: String,
    pub progress: f64,
    pub file_path: Option<String>,
    pub error_code: Option<String>,
    pub retry_at: Option<f64>,
    pub parent_id: Option<String>,
    pub priority: i64,
    pub scheduled_at: Option<String>,
    pub created_at: Option<String>,
    pub completed_at: Option<String>,
    pub speed: f64,
    pub eta: Option<f64>,
    pub file_size: Option<u64>,
    pub error_message: Option<String>,
    pub job_kind: String,
    pub resume_mode: String,
    #[serde(skip_serializing)]
    pub format_selected: Option<String>,
    #[serde(skip_serializing)]
    pub download_options: Value,
    #[serde(skip_serializing)]
    pub auth_required: bool,
    #[serde(skip_serializing)]
    pub retry_count: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct Counts {
    pub total: u64,
    pub unfinished: u64,
    pub paused: u64,
    pub scheduled: u64,
    pub history: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DownloadPage {
    pub jobs: Vec<JobRecord>,
    pub next_after: Option<String>,
    pub counts: Counts,
}

#[derive(Clone, Debug, Serialize)]
pub struct EventRecord {
    pub sequence: u64,
    pub topic: String,
    pub entity_id: Option<String>,
    pub revision: u64,
    pub kind: String,
}

#[derive(Debug)]
pub struct DbError {
    pub code: &'static str,
    pub message: String,
    pub details: Value,
}

impl DbError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: json!({}),
        }
    }
    pub fn with_details(mut self, details: Value) -> Self {
        self.details = details;
        self
    }
}

pub struct Database {
    conn: Mutex<Connection>,
    default_download_dir: PathBuf,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn resume_mode_for(status: &str, job_kind: &str) -> String {
    if job_kind == "playlist" || matches!(status, "postprocessing" | "waiting_for_children" | "complete" | "failed" | "cancelled") {
        "not_pausable".to_owned()
    } else if matches!(status, "downloading" | "paused" | "pausing") {
        "verified_partial".to_owned()
    } else {
        "restart_or_unverified".to_owned()
    }
}

fn map_job_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRecord> {
    let status: String = row.get("status")?;
    let job_kind: String = row
        .get::<_, Option<String>>("job_kind")
        .unwrap_or(None)
        .unwrap_or_else(|| "media".to_owned());
    let opts_raw: Option<String> = row.get("download_options").unwrap_or(None);
    let download_options = opts_raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    let file_size_i64: Option<i64> = row.get("file_size").unwrap_or(None);
    let progress_raw: f64 = row.get::<_, Option<f64>>("progress").unwrap_or(None).unwrap_or(0.0);
    let speed_raw: f64 = row.get::<_, Option<f64>>("speed").unwrap_or(None).unwrap_or(0.0);
    let eta_raw: Option<f64> = row.get("eta").unwrap_or(None);
    let rev_raw: i64 = row.get::<_, Option<i64>>("revision").unwrap_or(None).unwrap_or(1);

    Ok(JobRecord {
        id: row.get("id")?,
        url: row.get("url")?,
        revision: rev_raw.max(0) as u64,
        title: row.get("title")?,
        resume_mode: resume_mode_for(&status, &job_kind),
        status,
        progress: progress_raw.clamp(0.0, 100.0),
        file_path: row.get("file_path")?,
        error_code: row.get("error_code").unwrap_or(None),
        retry_at: row.get("retry_at").unwrap_or(None),
        parent_id: row.get("parent_id").unwrap_or(None),
        priority: row.get::<_, Option<i64>>("priority").unwrap_or(None).unwrap_or(0),
        scheduled_at: row.get("scheduled_at").unwrap_or(None),
        created_at: row.get("created_at").unwrap_or(None),
        completed_at: row.get("completed_at").unwrap_or(None),
        speed: speed_raw.max(0.0),
        eta: eta_raw.filter(|v| v.is_finite() && *v >= 0.0),
        file_size: file_size_i64.filter(|v| *v >= 0).map(|v| v as u64),
        error_message: row.get("error_message").unwrap_or(None),
        job_kind,
        format_selected: row.get("format_selected").unwrap_or(None),
        download_options,
        auth_required: row.get::<_, Option<i64>>("auth_required").unwrap_or(None).unwrap_or(0) != 0,
        retry_count: row.get::<_, Option<i64>>("retry_count").unwrap_or(None).unwrap_or(0),
    })
}

impl Database {
    pub fn open(db_path: &Path, default_download_dir: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Failed creating DB dir: {e}"))?;
        }
        let conn = Connection::open(db_path).map_err(|e| format!("Failed opening SQLite DB: {e}"))?;
        conn.pragma_update(None, "journal_mode", "WAL").ok();
        conn.pragma_update(None, "foreign_keys", "ON").ok();
        conn.busy_timeout(std::time::Duration::from_secs(5)).ok();

        let db = Self {
            conn: Mutex::new(conn),
            default_download_dir: default_download_dir.to_path_buf(),
        };
        db.init_schema()?;
        db.recover_interrupted_jobs()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "DB lock poisoned")?;
        let current_ver: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap_or(0);
        if current_ver > SCHEMA_VERSION {
            return Err(format!(
                "Database schema {current_ver} is newer than supported schema {SCHEMA_VERSION}"
            ));
        }

        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS config (
                key TEXT PRIMARY KEY,
                value TEXT
            );
            CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                url TEXT NOT NULL,
                title TEXT,
                thumbnail_url TEXT,
                status TEXT NOT NULL,
                progress REAL DEFAULT 0,
                speed REAL DEFAULT 0,
                eta REAL,
                file_size INTEGER,
                file_path TEXT,
                format_selected TEXT,
                error_message TEXT,
                created_at TEXT NOT NULL,
                completed_at TEXT,
                download_options TEXT,
                scheduled_at TEXT,
                retry_count INTEGER DEFAULT 0,
                attempt_count INTEGER NOT NULL DEFAULT 0,
                current_attempt_id TEXT,
                auth_required INTEGER NOT NULL DEFAULT 0,
                job_kind TEXT NOT NULL DEFAULT 'media',
                parent_id TEXT,
                playlist_index INTEGER,
                retry_at REAL,
                error_code TEXT,
                request_count INTEGER NOT NULL DEFAULT 0,
                revision INTEGER NOT NULL DEFAULT 1,
                priority INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS protocol_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                settings_revision INTEGER NOT NULL DEFAULT 1
            );
            INSERT OR IGNORE INTO protocol_state (id, settings_revision) VALUES (1, 1);
            CREATE TABLE IF NOT EXISTS protocol_events (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                topic TEXT NOT NULL,
                entity_id TEXT,
                revision INTEGER NOT NULL,
                kind TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS enqueue_receipts (
                key_hash TEXT PRIMARY KEY,
                request_hash TEXT NOT NULL,
                job_id TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings_receipts (
                key_hash TEXT PRIMARY KEY,
                request_hash TEXT NOT NULL,
                snapshot TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS control_action_receipts (
                key_hash TEXT PRIMARY KEY,
                request_hash TEXT NOT NULL,
                result TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS runnable_priority_downloads
                ON downloads(status, priority DESC, created_at ASC);
            "#,
        )
        .map_err(|e| format!("Schema init failed: {e}"))?;

        if current_ver < SCHEMA_VERSION {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION).ok();
        }

        // Seed missing default settings keys cleanly.
        let defaults = SettingsValues::defaults(&self.default_download_dir);
        let default_map = serde_json::to_value(&defaults)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        for (k, v) in default_map {
            let encoded = serde_json::to_string(&v).unwrap_or_else(|_| "null".into());
            conn.execute(
                "INSERT OR IGNORE INTO config (key, value) VALUES (?1, ?2)",
                params![k, encoded],
            )
            .ok();
        }
        Ok(())
    }

    fn recover_interrupted_jobs(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|_| "DB lock poisoned")?;
        // Active jobs from a killed session: pausing -> paused, running -> queued (or waiting_for_auth if auth_required).
        conn.execute(
            "UPDATE downloads SET status = 'paused', speed = 0, eta = NULL, revision = revision + 1 WHERE status = 'pausing'",
            [],
        )
        .ok();
        conn.execute(
            "UPDATE downloads SET status = 'waiting_for_auth', error_code = 'AUTH_REQUIRED', error_message = 'Fresh authentication required after restart', speed = 0, eta = NULL, revision = revision + 1
             WHERE status IN ('probing', 'downloading', 'postprocessing') AND auth_required = 1",
            [],
        )
        .ok();
        conn.execute(
            "UPDATE downloads SET status = 'queued', speed = 0, eta = NULL, revision = revision + 1
             WHERE status IN ('probing', 'downloading', 'postprocessing') AND auth_required = 0",
            [],
        )
        .ok();
        Ok(())
    }

    fn record_event_tx(conn: &Connection, topic: &str, entity_id: Option<&str>, revision: u64, kind: &str) {
        let _ = conn.execute(
            "INSERT INTO protocol_events (topic, entity_id, revision, kind) VALUES (?1, ?2, ?3, ?4)",
            params![topic, entity_id, revision as i64, kind],
        );
        // Prune event ring buffer to MAX_EVENT_HISTORY.
        let _ = conn.execute(
            "DELETE FROM protocol_events WHERE sequence <= (SELECT COALESCE(MAX(sequence), 0) - ?1 FROM protocol_events)",
            params![MAX_EVENT_HISTORY],
        );
    }

    fn load_settings_tx(&self, conn: &Connection) -> Result<SettingsSnapshot, DbError> {
        let revision: i64 = conn
            .query_row("SELECT settings_revision FROM protocol_state WHERE id = 1", [], |r| r.get(0))
            .unwrap_or(1);
        let mut defaults = serde_json::to_value(SettingsValues::defaults(&self.default_download_dir))
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        let obj = defaults.as_object_mut().unwrap();

        let mut stmt = conn
            .prepare("SELECT key, value FROM config")
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        for row in rows.flatten() {
            if obj.contains_key(&row.0) {
                if let Ok(parsed) = serde_json::from_str::<Value>(&row.1) {
                    obj.insert(row.0, parsed);
                }
            }
        }
        let values: SettingsValues = serde_json::from_value(defaults)
            .unwrap_or_else(|_| SettingsValues::defaults(&self.default_download_dir));
        Ok(SettingsSnapshot {
            revision: revision.max(0) as u64,
            values,
        })
    }

    pub fn get_settings(&self) -> Result<SettingsSnapshot, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        self.load_settings_tx(&conn)
    }

    pub fn patch_settings(
        &self,
        expected_revision: u64,
        patch: &serde_json::Map<String, Value>,
        idempotency_key: &str,
    ) -> Result<SettingsSnapshot, DbError> {
        let mut conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        if patch
            .get("custom_ytdlp_args")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            return Err(DbError::new(
                "UNSUPPORTED_OPTION",
                "Executable legacy arguments are unavailable through this contract",
            ));
        }

        let key_hash = sha256_hex(format!("settings:{idempotency_key}").as_bytes());
        let req_hash = sha256_hex(
            serde_json::to_string(&json!({ "expected_revision": expected_revision, "patch": patch }))
                .unwrap_or_default()
                .as_bytes(),
        );

        let tx = conn
            .transaction()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;

        if let Some((stored_req, stored_snap)) = tx
            .query_row(
                "SELECT request_hash, snapshot FROM settings_receipts WHERE key_hash = ?1",
                params![&key_hash],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
        {
            if stored_req != req_hash {
                return Err(DbError::new(
                    "IDEMPOTENCY_CONFLICT",
                    "This idempotency key was already used for a different settings update",
                ));
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(&stored_snap) {
                let rev = parsed["revision"].as_u64().unwrap_or(1);
                let vals: SettingsValues = serde_json::from_value(parsed["values"].clone())
                    .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
                return Ok(SettingsSnapshot { revision: rev, values: vals });
            }
        }

        let current = self.load_settings_tx(&tx)?;
        if current.revision != expected_revision {
            return Err(
                DbError::new("REVISION_CONFLICT", "Settings changed in another window; reload before saving")
                    .with_details(json!({ "current_revision": current.revision })),
            );
        }

        let mut merged = serde_json::to_value(&current.values)
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        let merged_obj = merged.as_object_mut().unwrap();
        for (k, v) in patch {
            if !merged_obj.contains_key(k) {
                return Err(DbError::new("BAD_REQUEST", format!("Unknown setting '{k}'")));
            }
            merged_obj.insert(k.clone(), v.clone());
        }
        let next_values: SettingsValues = serde_json::from_value(merged)
            .map_err(|e| DbError::new("BAD_REQUEST", format!("Invalid setting value: {e}")))?;
        next_values
            .validate()
            .map_err(|msg| DbError::new("BAD_REQUEST", msg))?;

        let next_rev = current.revision + 1;
        for (k, v) in patch {
            let encoded = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
            tx.execute(
                "INSERT INTO config (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![k, encoded],
            )
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        }
        tx.execute(
            "UPDATE protocol_state SET settings_revision = ?1 WHERE id = 1",
            params![next_rev as i64],
        )
        .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Self::record_event_tx(&tx, "settings", None, next_rev, "changed");

        let snapshot = SettingsSnapshot {
            revision: next_rev,
            values: next_values,
        };
        let snap_str = serde_json::to_string(&snapshot).unwrap_or_default();
        tx.execute(
            "INSERT OR REPLACE INTO settings_receipts (key_hash, request_hash, snapshot) VALUES (?1, ?2, ?3)",
            params![key_hash, req_hash, snap_str],
        )
        .ok();
        tx.commit()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Ok(snapshot)
    }

    pub fn counts_tx(conn: &Connection) -> Counts {
        let mut total = 0u64;
        let mut unfinished = 0u64;
        let mut paused = 0u64;
        let mut scheduled = 0u64;
        let mut history = 0u64;
        if let Ok(mut stmt) = conn.prepare("SELECT status, COUNT(*) FROM downloads GROUP BY status") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
                for (status, count) in rows.flatten() {
                    let c = count.max(0) as u64;
                    total += c;
                    if matches!(status.as_str(), "complete" | "failed" | "cancelled") {
                        history += c;
                    } else {
                        unfinished += c;
                        if matches!(status.as_str(), "paused" | "pausing") {
                            paused += c;
                        }
                        if status == "scheduled" {
                            scheduled += c;
                        }
                    }
                }
            }
        }
        Counts {
            total,
            unfinished,
            paused,
            scheduled,
            history,
        }
    }

    pub fn counts(&self) -> Counts {
        let Ok(conn) = self.conn.lock() else {
            return Counts { total: 0, unfinished: 0, paused: 0, scheduled: 0, history: 0 };
        };
        Self::counts_tx(&conn)
    }

    pub fn list_downloads(&self, limit: usize, after: Option<&str>, view: &str) -> Result<DownloadPage, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        let counts = Self::counts_tx(&conn);

        let where_clause = match view {
            "active" => "status NOT IN ('complete', 'failed', 'cancelled')",
            "history" => "status IN ('complete', 'failed', 'cancelled')",
            _ => "1 = 1",
        };

        let mut cursor_created: Option<String> = None;
        if let Some(after_id) = after {
            cursor_created = conn
                .query_row("SELECT created_at FROM downloads WHERE id = ?1", params![after_id], |r| r.get(0))
                .optional()
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        }

        let fetch_limit = (limit.clamp(1, 50) + 1) as i64;
        let mut jobs = Vec::new();

        if let (Some(after_id), Some(after_ts)) = (after, cursor_created) {
            let sql = format!(
                "SELECT * FROM downloads WHERE {where_clause} AND (created_at < ?1 OR (created_at = ?1 AND id < ?2))
                 ORDER BY created_at DESC, id DESC LIMIT ?3"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            let rows = stmt
                .query_map(params![after_ts, after_id, fetch_limit], map_job_row)
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            for row in rows.flatten() {
                jobs.push(row);
            }
        } else {
            let sql = format!(
                "SELECT * FROM downloads WHERE {where_clause} ORDER BY created_at DESC, id DESC LIMIT ?1"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            let rows = stmt
                .query_map(params![fetch_limit], map_job_row)
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            for row in rows.flatten() {
                jobs.push(row);
            }
        }

        let has_more = jobs.len() > limit.clamp(1, 50);
        if has_more {
            jobs.truncate(limit.clamp(1, 50));
        }
        let next_after = if has_more {
            jobs.last().map(|j| j.id.clone())
        } else {
            None
        };

        Ok(DownloadPage {
            jobs,
            next_after,
            counts,
        })
    }

    pub fn get_job(&self, job_id: &str) -> Result<Option<JobRecord>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        conn.query_row("SELECT * FROM downloads WHERE id = ?1", params![job_id], map_job_row)
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue(
        &self,
        idempotency_key: &str,
        request_intent: &Value,
        url: &str,
        format_id: &str,
        title: Option<&str>,
        thumbnail_url: Option<&str>,
        options: &Value,
        priority: i64,
        scheduled_at: Option<&str>,
        auth_required: bool,
        job_kind: &str,
    ) -> Result<(String, bool), DbError> {
        let mut conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        let key_hash = sha256_hex(format!("enqueue:{idempotency_key}").as_bytes());
        let req_hash = sha256_hex(serde_json::to_string(request_intent).unwrap_or_default().as_bytes());

        let tx = conn
            .transaction()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;

        if let Some((prev_req, prev_job)) = tx
            .query_row(
                "SELECT request_hash, job_id FROM enqueue_receipts WHERE key_hash = ?1",
                params![&key_hash],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
        {
            if prev_req != req_hash {
                return Err(DbError::new(
                    "IDEMPOTENCY_CONFLICT",
                    "This idempotency key was already used for a different download request",
                ));
            }
            return Ok((prev_job, false));
        }

        let job_id = uuid::Uuid::new_v4().to_string();
        let now = Utc::now().to_rfc3339();
        let status = if scheduled_at.is_some() { "scheduled" } else { "queued" };
        let opts_str = serde_json::to_string(options).unwrap_or_else(|_| "{}".into());

        tx.execute(
            "INSERT INTO downloads
             (id, url, title, thumbnail_url, status, progress, speed, format_selected, created_at,
              download_options, scheduled_at, auth_required, job_kind, revision, priority)
             VALUES (?1, ?2, ?3, ?4, ?5, 0.0, 0.0, ?6, ?7, ?8, ?9, ?10, ?11, 1, ?12)",
            params![
                &job_id,
                url,
                title,
                thumbnail_url,
                status,
                format_id,
                &now,
                opts_str,
                scheduled_at,
                if auth_required { 1 } else { 0 },
                job_kind,
                priority.clamp(-10, 10)
            ],
        )
        .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;

        tx.execute(
            "INSERT INTO enqueue_receipts (key_hash, request_hash, job_id, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![key_hash, req_hash, &job_id, &now],
        )
        .ok();
        Self::record_event_tx(&tx, "downloads", Some(&job_id), 1, "changed");
        tx.commit()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Ok((job_id, true))
    }

    pub fn promote_due_scheduled(&self) -> usize {
        let Ok(conn) = self.conn.lock() else { return 0; };
        let now = Utc::now().to_rfc3339();
        let mut promoted = 0usize;
        let ids: Vec<(String, i64)> = conn
            .prepare("SELECT id, revision FROM downloads WHERE status = 'scheduled' AND scheduled_at IS NOT NULL AND scheduled_at <= ?1")
            .ok()
            .and_then(|mut s| {
                s.query_map(params![&now], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        for (id, rev) in ids {
            let next_rev = (rev + 1) as u64;
            if conn
                .execute(
                    "UPDATE downloads SET status = 'queued', scheduled_at = NULL, revision = ?1 WHERE id = ?2 AND status = 'scheduled'",
                    params![next_rev as i64, &id],
                )
                .unwrap_or(0)
                > 0
            {
                Self::record_event_tx(&conn, "downloads", Some(&id), next_rev, "changed");
                promoted += 1;
            }
        }
        promoted
    }

    pub fn claim_next_queued(&self) -> Option<JobRecord> {
        let mut conn = self.conn.lock().ok()?;
        let tx = conn.transaction().ok()?;
        let job: JobRecord = tx
            .query_row(
                "SELECT * FROM downloads WHERE status = 'queued' ORDER BY priority DESC, created_at ASC LIMIT 1",
                [],
                map_job_row,
            )
            .optional()
            .ok()??;
        let next_rev = job.revision + 1;
        tx.execute(
            "UPDATE downloads SET status = 'probing', error_code = NULL, error_message = NULL,
             attempt_count = attempt_count + 1, revision = ?1 WHERE id = ?2 AND status = 'queued'",
            params![next_rev as i64, &job.id],
        )
        .ok()?;
        Self::record_event_tx(&tx, "downloads", Some(&job.id), next_rev, "changed");
        tx.commit().ok()?;
        let mut claimed = job;
        claimed.status = "probing".to_owned();
        claimed.revision = next_rev;
        Some(claimed)
    }

    fn sync_playlist_parent_tx(conn: &Connection, parent_id: &str) {
        let current: Option<(String, i64)> = conn
            .query_row(
                "SELECT status, revision FROM downloads WHERE id = ?1 AND job_kind = 'playlist'",
                params![parent_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let Some((cur_status, cur_rev)) = current else { return; };

        let children: Vec<(String, f64)> = conn
            .prepare("SELECT status, COALESCE(progress, 0.0) FROM downloads WHERE parent_id = ?1")
            .ok()
            .and_then(|mut s| {
                s.query_map(params![parent_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        if children.is_empty() {
            return;
        }

        let total = children.len();
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut cancelled = 0usize;
        let mut unfinished = 0usize;
        let mut progress_sum = 0.0_f64;

        for (st, prog) in &children {
            match st.as_str() {
                "complete" => {
                    completed += 1;
                    progress_sum += 100.0;
                }
                "failed" => {
                    failed += 1;
                    progress_sum += prog.clamp(0.0, 100.0);
                }
                "cancelled" => {
                    cancelled += 1;
                    progress_sum += prog.clamp(0.0, 100.0);
                }
                _ => {
                    unfinished += 1;
                    progress_sum += prog.clamp(0.0, 100.0);
                }
            }
        }

        let avg_progress = (progress_sum / total as f64).clamp(0.0, 100.0);
        let (next_status, err_code, err_msg, completed_at): (&str, Option<&str>, Option<String>, Option<String>) =
            if unfinished > 0 {
                ("waiting_for_children", None, None, None)
            } else if completed == total {
                ("complete", None, None, Some(Utc::now().to_rfc3339()))
            } else if cancelled == total {
                ("cancelled", None, None, None)
            } else {
                (
                    "failed",
                    Some("PLAYLIST_PARTIAL_FAILURE"),
                    Some(format!("{completed} of {total} playlist items completed; {failed} failed, {cancelled} cancelled")),
                    None,
                )
            };

        if cur_status == "cancelled" && next_status != "cancelled" {
            return;
        }

        let next_rev = (cur_rev + 1) as u64;
        let final_progress = if next_status == "complete" { 100.0 } else { avg_progress };
        let _ = conn.execute(
            "UPDATE downloads SET status = ?1, progress = ?2, speed = 0, eta = NULL,
             error_code = ?3, error_message = ?4, completed_at = COALESCE(?5, completed_at), revision = ?6
             WHERE id = ?7",
            params![
                next_status,
                final_progress,
                err_code,
                err_msg,
                completed_at,
                next_rev as i64,
                parent_id
            ],
        );
        Self::record_event_tx(conn, "downloads", Some(parent_id), next_rev, "changed");
    }

    pub fn unfinished_child_ids(&self, parent_id: &str) -> Vec<String> {
        let Ok(conn) = self.conn.lock() else { return vec![]; };
        conn.prepare(
            "SELECT id FROM downloads WHERE parent_id = ?1 AND status NOT IN ('complete', 'failed', 'cancelled')",
        )
        .ok()
        .and_then(|mut s| {
            s.query_map(params![parent_id], |r| r.get::<_, String>(0))
                .ok()
                .map(|rows| rows.flatten().collect())
        })
        .unwrap_or_default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn expand_playlist_children(
        &self,
        parent_id: &str,
        playlist_title: Option<&str>,
        entries: &[crate::playlist::PlaylistEntry],
        format_selected: Option<&str>,
        priority: i64,
        auth_required: bool,
        child_options: &Value,
    ) -> Result<Vec<(String, String)>, DbError> {
        let mut conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        let tx = conn
            .transaction()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;

        let parent_state: Option<(String, i64)> = tx
            .query_row(
                "SELECT status, revision FROM downloads WHERE id = ?1 AND job_kind = 'playlist'",
                params![parent_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        let Some((status, cur_rev)) = parent_state else {
            return Err(DbError::new("NOT_FOUND", "Playlist parent no longer exists"));
        };
        if matches!(status.as_str(), "cancelled" | "cancelling" | "complete" | "failed") {
            return Ok(vec![]);
        }

        let opts_str = serde_json::to_string(child_options).unwrap_or_else(|_| "{}".into());
        let mut created = Vec::with_capacity(entries.len());
        let now = Utc::now().to_rfc3339();

        for entry in entries {
            let child_id = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO downloads
                 (id, url, title, thumbnail_url, status, progress, speed, format_selected, created_at,
                  download_options, auth_required, job_kind, parent_id, playlist_index, revision, priority)
                 VALUES (?1, ?2, ?3, ?4, 'queued', 0.0, 0.0, ?5, ?6, ?7, ?8, 'media', ?9, ?10, 1, ?11)",
                params![
                    &child_id,
                    &entry.url,
                    entry.title.as_deref(),
                    entry.thumbnail_url.as_deref(),
                    format_selected,
                    &now,
                    &opts_str,
                    if auth_required { 1 } else { 0 },
                    parent_id,
                    entry.position as i64,
                    priority.clamp(-10, 10)
                ],
            )
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            Self::record_event_tx(&tx, "downloads", Some(&child_id), 1, "changed");
            created.push((child_id, entry.url.clone()));
        }

        let next_rev = (cur_rev + 1) as u64;
        tx.execute(
            "UPDATE downloads SET status = 'waiting_for_children', progress = 0.0, speed = 0.0, eta = NULL,
             title = COALESCE(?1, title), error_code = NULL, error_message = NULL, revision = ?2
             WHERE id = ?3",
            params![playlist_title, next_rev as i64, parent_id],
        )
        .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Self::record_event_tx(&tx, "downloads", Some(parent_id), next_rev, "changed");

        tx.commit()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Ok(created)
    }

    pub fn update_progress(
        &self,
        job_id: &str,
        status: &str,
        progress: f64,
        speed: f64,
        eta: Option<f64>,
        file_size: Option<u64>,
        title: Option<&str>,
    ) {
        let Ok(conn) = self.conn.lock() else { return; };
        let current_meta: Option<(i64, Option<String>)> = conn
            .query_row(
                "SELECT revision, parent_id FROM downloads WHERE id = ?1",
                params![job_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        let (current_rev, parent_id) = current_meta.unwrap_or((1, None));
        let next_rev = (current_rev + 1) as u64;
        let updated = conn
            .execute(
                "UPDATE downloads SET status = ?1, progress = ?2, speed = ?3, eta = ?4,
                 file_size = COALESCE(?5, file_size), title = COALESCE(?6, title), revision = ?7
                 WHERE id = ?8 AND status NOT IN ('cancelled', 'cancelling', 'paused', 'pausing', 'complete')",
                params![
                    status,
                    progress.clamp(0.0, 100.0),
                    speed.max(0.0),
                    eta,
                    file_size.map(|v| v as i64),
                    title,
                    next_rev as i64,
                    job_id
                ],
            )
            .unwrap_or(0);
        if updated > 0 {
            Self::record_event_tx(&conn, "downloads", Some(job_id), next_rev, "changed");
            if let Some(pid) = parent_id.as_deref() {
                Self::sync_playlist_parent_tx(&conn, pid);
            }
        }
    }

    pub fn finish_job(
        &self,
        job_id: &str,
        status: &str,
        file_path: Option<&str>,
        file_size: Option<u64>,
        title: Option<&str>,
        error_code: Option<&str>,
        error_message: Option<&str>,
    ) {
        let Ok(conn) = self.conn.lock() else { return; };
        let current: Option<(String, i64, Option<String>)> = conn
            .query_row(
                "SELECT status, revision, parent_id FROM downloads WHERE id = ?1",
                params![job_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()
            .flatten();
        let Some((cur_status, cur_rev, parent_id)) = current else { return; };
        if cur_status == "cancelled" && status != "cancelled" {
            return;
        }
        let next_rev = (cur_rev + 1) as u64;
        let completed_at = if status == "complete" {
            Some(Utc::now().to_rfc3339())
        } else {
            None
        };
        let progress_val = if status == "complete" { Some(100.0_f64) } else { None };
        let _ = conn.execute(
            "UPDATE downloads SET status = ?1, progress = COALESCE(?2, progress), speed = 0, eta = NULL,
             file_path = COALESCE(?3, file_path), file_size = COALESCE(?4, file_size),
             title = COALESCE(?5, title), error_code = ?6, error_message = ?7,
             completed_at = COALESCE(?8, completed_at), revision = ?9 WHERE id = ?10",
            params![
                status,
                progress_val,
                file_path,
                file_size.map(|v| v as i64),
                title,
                error_code,
                error_message,
                completed_at,
                next_rev as i64,
                job_id
            ],
        );
        Self::record_event_tx(&conn, "downloads", Some(job_id), next_rev, "changed");
        if let Some(pid) = parent_id.as_deref() {
            Self::sync_playlist_parent_tx(&conn, pid);
        }
    }

    pub fn apply_action(
        &self,
        idempotency_key: &str,
        job_id: &str,
        expected_revision: u64,
        action: &str,
        priority: Option<i64>,
        scheduled_at: Option<&str>,
    ) -> Result<Value, DbError> {
        let mut conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        let key_hash = sha256_hex(format!("action:{idempotency_key}").as_bytes());
        let req_hash = sha256_hex(
            serde_json::to_string(&json!({
                "job_id": job_id,
                "expected_revision": expected_revision,
                "action": action,
                "priority": priority,
                "scheduled_at": scheduled_at
            }))
            .unwrap_or_default()
            .as_bytes(),
        );

        let tx = conn
            .transaction()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;

        if let Some((prev_req, prev_res)) = tx
            .query_row(
                "SELECT request_hash, result FROM control_action_receipts WHERE key_hash = ?1",
                params![&key_hash],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
        {
            if prev_req != req_hash {
                return Err(DbError::new(
                    "IDEMPOTENCY_CONFLICT",
                    "This key was already used for a different download action",
                ));
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(&prev_res) {
                return Ok(parsed);
            }
        }

        let Some(job) = tx
            .query_row("SELECT * FROM downloads WHERE id = ?1", params![job_id], map_job_row)
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
        else {
            return Err(DbError::new("NOT_FOUND", "The selected download no longer exists"));
        };

        if job.revision != expected_revision {
            return Err(
                DbError::new("REVISION_CONFLICT", "This download changed in another window; refresh and try again")
                    .with_details(json!({ "current_revision": job.revision })),
            );
        }

        let next_rev = job.revision + 1;
        let accepted_status: String;
        let event_kind;

        match action {
            "cancel" => {
                if matches!(job.status.as_str(), "complete" | "failed" | "cancelled") {
                    return Err(DbError::new("STATE_CONFLICT", "Finished downloads cannot be cancelled"));
                }
                accepted_status = "cancelled".to_owned();
                event_kind = "changed";
                tx.execute(
                    "UPDATE downloads SET status = 'cancelled', speed = 0, eta = NULL, revision = ?1 WHERE id = ?2",
                    params![next_rev as i64, job_id],
                )
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
                // Atomic cascade: cancelling a playlist parent cancels all unfinished children in the same transaction.
                if job.job_kind == "playlist" {
                    let child_rows: Vec<(String, i64)> = tx
                        .prepare(
                            "SELECT id, revision FROM downloads WHERE parent_id = ?1 AND status NOT IN ('complete', 'failed', 'cancelled')",
                        )
                        .ok()
                        .and_then(|mut s| {
                            s.query_map(params![job_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                                .ok()
                                .map(|rows| rows.flatten().collect())
                        })
                        .unwrap_or_default();
                    for (cid, crev) in child_rows {
                        let cnext = (crev + 1) as u64;
                        let _ = tx.execute(
                            "UPDATE downloads SET status = 'cancelled', speed = 0, eta = NULL, revision = ?1 WHERE id = ?2",
                            params![cnext as i64, &cid],
                        );
                        Self::record_event_tx(&tx, "downloads", Some(&cid), cnext, "changed");
                    }
                }
            }
            "pause" => {
                if matches!(job.status.as_str(), "complete" | "failed" | "cancelled" | "paused" | "pausing" | "postprocessing") {
                    return Err(DbError::new("STATE_CONFLICT", "This download cannot be paused in its current state"));
                }
                accepted_status = "paused".to_owned();
                event_kind = "changed";
                tx.execute(
                    "UPDATE downloads SET status = 'paused', speed = 0, eta = NULL, revision = ?1 WHERE id = ?2",
                    params![next_rev as i64, job_id],
                )
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            }
            "resume" => {
                if job.status != "paused" {
                    return Err(DbError::new("STATE_CONFLICT", "Only paused downloads can be resumed"));
                }
                accepted_status = if job.scheduled_at.is_some() {
                    "scheduled".to_owned()
                } else {
                    "queued".to_owned()
                };
                event_kind = "changed";
                tx.execute(
                    "UPDATE downloads SET status = ?1, error_code = NULL, error_message = NULL, revision = ?2 WHERE id = ?3",
                    params![&accepted_status, next_rev as i64, job_id],
                )
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            }
            "retry" | "authenticate" => {
                if action == "authenticate" && job.status != "waiting_for_auth" {
                    return Err(DbError::new("STATE_CONFLICT", "This download no longer waits for authentication"));
                }
                if !matches!(job.status.as_str(), "failed" | "cancelled" | "waiting_for_auth") {
                    return Err(DbError::new("STATE_CONFLICT", "Only failed, cancelled, or auth-waiting downloads can be retried"));
                }
                accepted_status = "queued".to_owned();
                event_kind = "changed";
                tx.execute(
                    "UPDATE downloads SET status = 'queued', progress = 0, speed = 0, eta = NULL,
                     error_code = NULL, error_message = NULL, retry_at = NULL, revision = ?1 WHERE id = ?2",
                    params![next_rev as i64, job_id],
                )
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            }
            "set_priority" => {
                let prio = priority.ok_or_else(|| DbError::new("BAD_REQUEST", "priority is required"))?;
                accepted_status = job.status.clone();
                event_kind = "changed";
                tx.execute(
                    "UPDATE downloads SET priority = ?1, revision = ?2 WHERE id = ?3",
                    params![prio.clamp(-10, 10), next_rev as i64, job_id],
                )
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            }
            "set_schedule" => {
                if !matches!(job.status.as_str(), "queued" | "scheduled" | "paused" | "retry_wait") {
                    return Err(DbError::new("STATE_CONFLICT", "Cannot reschedule a download in this state"));
                }
                accepted_status = if job.status == "paused" {
                    "paused".to_owned()
                } else if scheduled_at.is_some() {
                    "scheduled".to_owned()
                } else {
                    "queued".to_owned()
                };
                event_kind = "changed";
                tx.execute(
                    "UPDATE downloads SET status = ?1, scheduled_at = ?2, revision = ?3 WHERE id = ?4",
                    params![&accepted_status, scheduled_at, next_rev as i64, job_id],
                )
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            }
            "delete_history" => {
                if !matches!(job.status.as_str(), "complete" | "failed" | "cancelled") {
                    return Err(DbError::new("STATE_CONFLICT", "Only finished, failed, or cancelled items can be removed from history"));
                }
                accepted_status = "deleted".to_owned();
                event_kind = "deleted";
                tx.execute("DELETE FROM downloads WHERE id = ?1", params![job_id])
                    .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            }
            _ => return Err(DbError::new("BAD_REQUEST", "Unsupported action")),
        }

        Self::record_event_tx(&tx, "downloads", Some(job_id), next_rev, event_kind);
        if let Some(pid) = job.parent_id.as_deref() {
            Self::sync_playlist_parent_tx(&tx, pid);
        }
        let result = json!({
            "job_id": job_id,
            "action": action,
            "accepted_status": accepted_status,
            "accepted_revision": next_rev,
        });
        tx.execute(
            "INSERT OR REPLACE INTO control_action_receipts (key_hash, request_hash, result) VALUES (?1, ?2, ?3)",
            params![key_hash, req_hash, serde_json::to_string(&result).unwrap_or_default()],
        )
        .ok();
        tx.commit()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Ok(result)
    }

    pub fn clear_history(&self, idempotency_key: &str) -> Result<Value, DbError> {
        let mut conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        let key_hash = sha256_hex(format!("clear_history:{idempotency_key}").as_bytes());
        let tx = conn
            .transaction()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;

        if let Some(prev_res) = tx
            .query_row(
                "SELECT result FROM control_action_receipts WHERE key_hash = ?1",
                params![&key_hash],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
        {
            if let Ok(parsed) = serde_json::from_str::<Value>(&prev_res) {
                return Ok(parsed);
            }
        }

        let deleted = tx
            .execute("DELETE FROM downloads WHERE status IN ('complete', 'failed', 'cancelled')", [])
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))? as u64;
        let retained: i64 = tx
            .query_row("SELECT COUNT(*) FROM downloads", [], |r| r.get(0))
            .unwrap_or(0);
        if deleted > 0 {
            Self::record_event_tx(&tx, "downloads", None, 1, "deleted");
        }
        let result = json!({
            "deleted_count": deleted,
            "retained_count": retained.max(0) as u64,
        });
        tx.execute(
            "INSERT OR REPLACE INTO control_action_receipts (key_hash, request_hash, result) VALUES (?1, 'clear', ?2)",
            params![key_hash, serde_json::to_string(&result).unwrap_or_default()],
        )
        .ok();
        tx.commit()
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        Ok(result)
    }

    pub fn read_events(
        &self,
        current_instance_id: &str,
        requested_instance_id: Option<&str>,
        cursor: u64,
        limit: usize,
    ) -> Result<Value, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::new("INTERNAL_ERROR", "DB lock"))?;
        let (min_seq, max_seq): (Option<i64>, Option<i64>) = conn
            .query_row("SELECT MIN(sequence), MAX(sequence) FROM protocol_events", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap_or((None, None));
        let latest = max_seq.unwrap_or(0).max(0) as u64;
        let earliest = min_seq.unwrap_or(0).max(0) as u64;

        let needs_resnapshot = requested_instance_id != Some(current_instance_id)
            || cursor > latest
            || (cursor > 0 && earliest > 0 && cursor + 1 < earliest);

        if needs_resnapshot {
            let settings = self.load_settings_tx(&conn)?;
            let counts = Self::counts_tx(&conn);
            let page_limit = limit.min(25);
            let fetch_limit = (page_limit + 1) as i64;
            let mut stmt = conn
                .prepare("SELECT * FROM downloads ORDER BY created_at DESC, id DESC LIMIT ?1")
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
            let mut jobs: Vec<JobRecord> = stmt
                .query_map(params![fetch_limit], map_job_row)
                .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
                .flatten()
                .collect();
            let has_more = jobs.len() > page_limit;
            if has_more {
                jobs.truncate(page_limit);
            }
            let next_after = if has_more { jobs.last().map(|j| j.id.clone()) } else { None };
            return Ok(json!({
                "instance_id": current_instance_id,
                "cursor": latest,
                "resnapshot": true,
                "has_more": false,
                "snapshot": {
                    "instance_id": current_instance_id,
                    "cursor": latest,
                    "settings": settings,
                    "jobs": jobs,
                    "next_after": next_after,
                    "counts": counts,
                },
                "events": [],
            }));
        }

        let fetch = (limit.clamp(1, 100) + 1) as i64;
        let mut stmt = conn
            .prepare("SELECT sequence, topic, entity_id, revision, kind FROM protocol_events WHERE sequence > ?1 ORDER BY sequence ASC LIMIT ?2")
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?;
        let mut events: Vec<EventRecord> = stmt
            .query_map(params![cursor as i64, fetch], |r| {
                Ok(EventRecord {
                    sequence: r.get::<_, i64>(0)?.max(0) as u64,
                    topic: r.get(1)?,
                    entity_id: r.get(2)?,
                    revision: r.get::<_, i64>(3)?.max(0) as u64,
                    kind: r.get(4)?,
                })
            })
            .map_err(|e| DbError::new("INTERNAL_ERROR", e.to_string()))?
            .flatten()
            .collect();
        let has_more = events.len() > limit.clamp(1, 100);
        if has_more {
            events.truncate(limit.clamp(1, 100));
        }
        let next_cursor = events.last().map(|e| e.sequence).unwrap_or(cursor);

        Ok(json!({
            "instance_id": current_instance_id,
            "cursor": next_cursor,
            "resnapshot": false,
            "has_more": has_more,
            "snapshot": null,
            "events": events,
        }))
    }

    pub fn recent_errors(&self) -> Vec<String> {
        let Ok(conn) = self.conn.lock() else { return vec![]; };
        let Ok(mut stmt) = conn.prepare(
            "SELECT error_code, error_message FROM downloads WHERE error_code IS NOT NULL OR error_message IS NOT NULL ORDER BY created_at DESC LIMIT 10",
        ) else {
            return vec![];
        };
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .ok();
        let mut out = Vec::new();
        if let Some(iter) = rows {
            for (code, msg) in iter.flatten() {
                match (code, msg) {
                    (Some(c), Some(m)) => out.push(format!("{c}: {m}")),
                    (Some(c), None) => out.push(c),
                    (None, Some(m)) => out.push(m),
                    (None, None) => {}
                }
            }
        }
        out
    }

    pub fn legacy_spike_jobs(&self) -> (Vec<Value>, bool) {
        let Ok(conn) = self.conn.lock() else { return (vec![], false); };
        let counts = Self::counts_tx(&conn);
        let mut jobs = Vec::new();
        if let Ok(mut stmt) = conn.prepare("SELECT * FROM downloads ORDER BY created_at DESC LIMIT 50") {
            if let Ok(rows) = stmt.query_map([], map_job_row) {
                for j in rows.flatten() {
                    if let Ok(v) = serde_json::to_value(j) {
                        jobs.push(v);
                    }
                }
            }
        }
        (jobs, counts.unfinished > 0)
    }

    pub fn update_job_options_extra(&self, job_id: &str, extra: HashMap<String, Value>) {
        let Ok(conn) = self.conn.lock() else { return; };
        if let Ok(Some(raw)) = conn
            .query_row("SELECT download_options FROM downloads WHERE id = ?1", params![job_id], |r| {
                r.get::<_, Option<String>>(0)
            })
            .optional()
        {
            let mut parsed = raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or_else(|| json!({}));
            if let Some(obj) = parsed.as_object_mut() {
                for (k, v) in extra {
                    obj.insert(k, v);
                }
            }
            let _ = conn.execute(
                "UPDATE downloads SET download_options = ?1 WHERE id = ?2",
                params![serde_json::to_string(&parsed).unwrap_or_else(|_| "{}".into()), job_id],
            );
        }
    }
}
