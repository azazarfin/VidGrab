//! Protocol v1 control plane and async Tokio download queue manager.

use crate::auth::{AuthContext, AuthCreateParams, AuthError, CredentialStore, validate_http_url};
use crate::components::MediaTools;
use crate::dash::is_dash_url;
use crate::db::{Database, DbError, SCHEMA_VERSION};
use crate::downloader::{build_http_client, execute_download, is_extractor_site, is_hls_url, probe_media};
use crate::playlist::{expand_playlist_url, parse_playlist_selection};
use crate::tool_manager;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub data_dir: PathBuf,
    pub download_dir: PathBuf,
    pub extra_tool_dirs: Vec<PathBuf>,
}

pub struct ControlCore {
    pub instance_id: String,
    pub data_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub db: Arc<Database>,
    pub credentials: Mutex<CredentialStore>,
    pub job_auth: Mutex<HashMap<String, AuthContext>>,
    pub active_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub active_count: Arc<std::sync::atomic::AtomicUsize>,
    pub tool_dirs: Vec<PathBuf>,
    pub tools: RwLock<MediaTools>,
    pub client: Client,
    pub wakeup: Arc<Notify>,
    pub shutdown: Arc<AtomicBool>,
    pub on_change: RwLock<Option<Arc<dyn Fn(&'static str) + Send + Sync>>>,
}

fn ok_response(request_id: &str, data: Value) -> Value {
    json!({
        "protocol_version": 1,
        "request_id": request_id,
        "ok": true,
        "data": data,
    })
}

fn normalize_v1_error_code(code: &str) -> &'static str {
    match code {
        "BAD_REQUEST" => "BAD_REQUEST",
        "APP_INCOMPATIBLE" => "APP_INCOMPATIBLE",
        "UNAUTHORIZED" => "UNAUTHORIZED",
        "ORIGIN_REJECTED" => "ORIGIN_REJECTED",
        "UNSUPPORTED_OPERATION" => "UNSUPPORTED_OPERATION",
        "UNSUPPORTED_OPTION" => "UNSUPPORTED_OPTION",
        "ENGINE_UNAVAILABLE" | "COMPONENT_MISSING" => "ENGINE_UNAVAILABLE",
        "APP_MISSING" => "APP_MISSING",
        "APP_UNAVAILABLE" => "APP_UNAVAILABLE",
        "BROWSER_DISCONNECTED" => "BROWSER_DISCONNECTED",
        "BROWSER_CONNECTION_UNAVAILABLE" => "BROWSER_CONNECTION_UNAVAILABLE",
        "REQUEST_OUTCOME_UNKNOWN" => "REQUEST_OUTCOME_UNKNOWN",
        "REVISION_CONFLICT" => "REVISION_CONFLICT",
        "IDEMPOTENCY_CONFLICT" => "IDEMPOTENCY_CONFLICT",
        "RECEIPT_EXPIRED" => "RECEIPT_EXPIRED",
        "CAPACITY_EXCEEDED" => "CAPACITY_EXCEEDED",
        "MESSAGE_TOO_LARGE" => "MESSAGE_TOO_LARGE",
        "AUTH_REQUIRED" => "AUTH_REQUIRED",
        "RATE_LIMITED" | "ADMISSION_LIMITED" => "RATE_LIMITED",
        "UNSUPPORTED_MEDIA" | "DRM_PROTECTED" | "PLAYLIST_UNSUPPORTED" => "UNSUPPORTED_MEDIA",
        "AUTH_CONTEXT_EXPIRED" => "AUTH_CONTEXT_EXPIRED",
        "AUTH_CONTEXT_SCOPE" => "AUTH_CONTEXT_SCOPE",
        "STATE_CONFLICT" | "CANCELLED" => "STATE_CONFLICT",
        "NOT_FOUND" => "NOT_FOUND",
        "REQUEST_BUDGET_EXHAUSTED" => "REQUEST_BUDGET_EXHAUSTED",
        "NETWORK_ERROR" => "NETWORK_ERROR",
        "HTTP_ERROR" => "HTTP_ERROR",
        "PROBE_EXPIRED" => "PROBE_EXPIRED",
        "PROBE_CONTEXT_SCOPE" => "PROBE_CONTEXT_SCOPE",
        "FORMAT_UNAVAILABLE" => "FORMAT_UNAVAILABLE",
        "BROWSER_CONTEXT_EXPIRED" => "BROWSER_CONTEXT_EXPIRED",
        "BROWSER_CONTEXT_REQUIRED" => "BROWSER_CONTEXT_REQUIRED",
        _ => "INTERNAL_ERROR",
    }
}

fn err_response(request_id: Option<&str>, code: &str, message: &str, provenance: &str, details: Value) -> Value {
    let valid_code = normalize_v1_error_code(code);
    let valid_prov = match provenance {
        "local" | "engine" | "upstream" => provenance,
        _ => "engine",
    };
    let safe_message: String = message.chars().take(512).collect();
    json!({
        "protocol_version": 1,
        "request_id": request_id,
        "ok": false,
        "error": {
            "code": valid_code,
            "message": safe_message,
            "retryable": matches!(valid_code, "RATE_LIMITED" | "NETWORK_ERROR" | "CAPACITY_EXCEEDED" | "ENGINE_UNAVAILABLE"),
            "retry_at": null,
            "request_id": request_id,
            "provenance": valid_prov,
            "details": details,
        }
    })
}

impl From<DbError> for (&'static str, String, Value) {
    fn from(err: DbError) -> Self {
        (err.code, err.message, err.details)
    }
}

impl From<AuthError> for (&'static str, String, Value) {
    fn from(err: AuthError) -> Self {
        (err.code, err.message, json!({}))
    }
}

fn check_dir_writable(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".vidgrab-write-check-{}", std::process::id()));
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn available_disk_bytes(dir: &Path) -> Option<u64> {
    let target = if dir.exists() {
        dir
    } else {
        dir.ancestors().find(|p| p.exists())?
    };
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(target.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } == 0 {
            let frsize = if stat.f_frsize > 0 { stat.f_frsize as u64 } else { stat.f_bsize as u64 };
            return Some((stat.f_bavail as u64).saturating_mul(frsize));
        }
        None
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = target.as_os_str().encode_wide().chain([0]).collect();
        let mut free_avail: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 { Some(free_avail) } else { None }
    }
}

fn auto_tools_allowed_for_url(url: &str) -> bool {
    if std::env::var_os("VIDGRAB_DISABLE_AUTO_TOOLS").is_some_and(|v| v == "1") {
        return false;
    }
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "[::1]"
        || host.ends_with(".invalid")
        || host.ends_with(".test")
        || host.ends_with(".local")
        || host.ends_with(".localhost")
    {
        return false;
    }
    true
}

impl ControlCore {
    pub fn new(config: EngineConfig) -> Result<Arc<Self>, String> {
        std::fs::create_dir_all(&config.data_dir).map_err(|e| format!("Failed creating data dir: {e}"))?;
        let temp_dir = config.data_dir.join("tmp");
        std::fs::create_dir_all(&temp_dir).ok();
        let db_path = config.data_dir.join("vidgrab.db");
        let db = Arc::new(Database::open(&db_path, &config.download_dir)?);
        let instance_id = format!("rust-{}", uuid::Uuid::new_v4());
        let mut tool_dirs = vec![config.data_dir.join("tools")];
        for dir in config.extra_tool_dirs {
            if !tool_dirs.contains(&dir) {
                tool_dirs.push(dir);
            }
        }
        let tools = MediaTools::discover(&tool_dirs);
        let client = build_http_client()?;

        Ok(Arc::new(Self {
            credentials: Mutex::new(CredentialStore::new(instance_id.clone())),
            instance_id,
            data_dir: config.data_dir,
            temp_dir,
            db,
            job_auth: Mutex::new(HashMap::new()),
            active_cancels: Mutex::new(HashMap::new()),
            active_count: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            tool_dirs,
            tools: RwLock::new(tools),
            client,
            wakeup: Arc::new(Notify::new()),
            shutdown: Arc::new(AtomicBool::new(false)),
            on_change: RwLock::new(None),
        }))
    }

    pub fn set_change_listener(&self, listener: Option<Arc<dyn Fn(&'static str) + Send + Sync>>) {
        if let Ok(mut guard) = self.on_change.write() {
            *guard = listener;
        }
    }

    pub fn emit_change(&self, topic: &'static str) {
        if let Ok(guard) = self.on_change.read() {
            if let Some(cb) = guard.as_ref() {
                cb(topic);
            }
        }
    }

    pub fn current_tools(&self) -> MediaTools {
        self.tools
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| MediaTools::discover(&self.tool_dirs))
    }

    pub fn refresh_tools(&self) -> MediaTools {
        let fresh = MediaTools::discover(&self.tool_dirs);
        if let Ok(mut guard) = self.tools.write() {
            *guard = fresh.clone();
        }
        fresh
    }

    pub fn spawn_scheduler(self: &Arc<Self>, handle: &tokio::runtime::Handle) {
        let core = Arc::clone(self);
        handle.spawn(async move {
            while !core.shutdown.load(Ordering::Acquire) {
                core.db.promote_due_scheduled();

                let max_concurrent = core
                    .db
                    .get_settings()
                    .map(|s| s.values.max_concurrent.clamp(1, 10) as usize)
                    .unwrap_or(3);

                while !core.shutdown.load(Ordering::Acquire)
                    && core.active_count.load(Ordering::Acquire) < max_concurrent
                {
                    let Some(job) = core.db.claim_next_queued() else {
                        break;
                    };
                    core.active_count.fetch_add(1, Ordering::AcqRel);
                    let worker_core = Arc::clone(&core);
                    tokio::spawn(async move {
                        worker_core.run_job(job).await;
                        worker_core.active_count.fetch_sub(1, Ordering::AcqRel);
                        worker_core.wakeup.notify_one();
                    });
                }

                tokio::select! {
                    _ = core.wakeup.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
            }
        });
    }

    async fn ensure_tools_for_request(
        &self,
        url: &str,
        needs_extractor: bool,
        needs_ffmpeg: bool,
    ) -> MediaTools {
        let mut active = self.current_tools();
        if active.ytdlp.is_none() || active.ffmpeg.is_none() || active.js_runtime.is_none() {
            active = self.refresh_tools();
        }
        if !auto_tools_allowed_for_url(url) {
            return active;
        }
        let mut changed = false;
        if needs_extractor && active.ytdlp.is_none() {
            if let Ok(true) = tool_manager::ensure_tool_installed(&self.data_dir, &self.tool_dirs, "yt-dlp").await {
                changed = true;
            }
        }
        if needs_extractor && active.js_runtime.is_none() {
            if let Ok(true) = tool_manager::ensure_tool_installed(&self.data_dir, &self.tool_dirs, "quickjs").await {
                changed = true;
            }
        }
        if needs_ffmpeg && active.ffmpeg.is_none() {
            if let Ok(true) = tool_manager::ensure_tool_installed(&self.data_dir, &self.tool_dirs, "ffmpeg").await {
                changed = true;
            }
        }
        if changed {
            active = self.refresh_tools();
            self.emit_change("status");
        }
        active
    }

    async fn run_job(&self, job: crate::db::JobRecord) {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        {
            if let Ok(mut map) = self.active_cancels.lock() {
                map.insert(job.id.clone(), cancel_flag.clone());
            }
        }

        let auth = self
            .job_auth
            .lock()
            .ok()
            .and_then(|map| map.get(&job.id).cloned());
        if job.auth_required && auth.is_none() {
            self.db.finish_job(
                &job.id,
                "waiting_for_auth",
                None,
                None,
                None,
                Some("AUTH_REQUIRED"),
                Some("Attach a fresh Bearer token, headers, or browser cookies to continue"),
            );
            if let Ok(mut map) = self.active_cancels.lock() {
                map.remove(&job.id);
            }
            return;
        }

        let settings = match self.db.get_settings() {
            Ok(snap) => snap.values,
            Err(err) => {
                self.db.finish_job(&job.id, "failed", None, None, None, Some(err.code), Some(&err.message));
                if let Ok(mut map) = self.active_cancels.lock() {
                    map.remove(&job.id);
                }
                return;
            }
        };

        let audio_only = job
            .download_options
            .get("audio_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let audio_format = job
            .download_options
            .get("audio_format")
            .and_then(Value::as_str)
            .unwrap_or("mp3")
            .to_owned();
        let format_id = job
            .format_selected
            .clone()
            .unwrap_or_else(|| settings.default_format.clone());

        let extractor = is_extractor_site(&job.url);
        let needs_ffmpeg = audio_only
            || extractor
            || is_hls_url(&job.url, None)
            || is_dash_url(&job.url, None);
        let active_tools = self
            .ensure_tools_for_request(&job.url, extractor, needs_ffmpeg)
            .await;

        // Playlist parent expansion: resolve finite child entries and enqueue them atomically.
        if job.job_kind == "playlist" {
            let selection = job
                .download_options
                .get("playlist_items")
                .and_then(Value::as_str);
            let expand_res = expand_playlist_url(
                &self.client,
                &job.url,
                selection,
                auth.as_ref(),
                &active_tools,
                &self.temp_dir,
                &cancel_flag,
            )
            .await;

            if let Ok(mut map) = self.active_cancels.lock() {
                map.remove(&job.id);
            }

            match expand_res {
                Ok(expanded) => {
                    let mut child_opts = job.download_options.clone();
                    if let Some(obj) = child_opts.as_object_mut() {
                        obj.insert("is_playlist".into(), json!(false));
                        obj.remove("playlist_items");
                    }
                    let title_override = job
                        .title
                        .as_deref()
                        .filter(|t| !t.trim().is_empty())
                        .or(expanded.title.as_deref());
                    match self.db.expand_playlist_children(
                        &job.id,
                        title_override,
                        &expanded.entries,
                        job.format_selected.as_deref(),
                        job.priority,
                        auth.is_some(),
                        &child_opts,
                    ) {
                        Ok(children) => {
                            if let Some(ref parent_auth) = auth {
                                if let Ok(mut map) = self.job_auth.lock() {
                                    for (child_id, child_url) in &children {
                                        let mut child_ctx = parent_auth.clone();
                                        child_ctx.scope_url = child_url.clone();
                                        child_ctx.job_id = Some(child_id.clone());
                                        map.insert(child_id.clone(), child_ctx);
                                    }
                                    map.remove(&job.id);
                                }
                            }
                            self.emit_change("downloads");
                            self.wakeup.notify_one();
                        }
                        Err(err) => {
                            self.db.finish_job(
                                &job.id,
                                "failed",
                                None,
                                None,
                                None,
                                Some(err.code),
                                Some(&err.message),
                            );
                            self.emit_change("downloads");
                        }
                    }
                }
                Err(err) if err.cancelled => {
                    if let Ok(Some(cur)) = self.db.get_job(&job.id) {
                        if cur.status != "cancelled" {
                            self.db.finish_job(&job.id, "cancelled", None, None, None, None, None);
                            self.emit_change("downloads");
                        }
                    }
                }
                Err(err) if err.code == "AUTH_REQUIRED" => {
                    self.db.finish_job(
                        &job.id,
                        "waiting_for_auth",
                        None,
                        None,
                        None,
                        Some("AUTH_REQUIRED"),
                        Some(&err.message),
                    );
                    self.emit_change("downloads");
                }
                Err(err) => {
                    self.db.finish_job(
                        &job.id,
                        "failed",
                        None,
                        None,
                        None,
                        Some(err.code),
                        Some(&err.message),
                    );
                    self.emit_change("downloads");
                }
            }
            return;
        }

        let db_for_cb = Arc::clone(&self.db);
        let job_id_for_cb = job.id.clone();
        let last_db_write = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
        let change_cb = self.on_change.read().ok().and_then(|g| g.clone());
        let progress_cb = Arc::new(move |update: crate::downloader::ProgressUpdate| {
            let should_write = last_db_write
                .lock()
                .map(|mut last| {
                    if last.elapsed() >= Duration::from_millis(200) || update.status != "downloading" {
                        *last = Instant::now();
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(true);
            if should_write {
                db_for_cb.update_progress(
                    &job_id_for_cb,
                    update.status,
                    update.progress,
                    update.speed,
                    update.eta,
                    update.file_size,
                    update.title.as_deref(),
                );
                if let Some(ref cb) = change_cb {
                    cb("downloads");
                }
            }
        });

        let result = execute_download(
            &self.client,
            &job.id,
            &job.url,
            &format_id,
            job.title.as_deref(),
            audio_only,
            &audio_format,
            auth.as_ref(),
            &settings,
            &active_tools,
            &self.temp_dir,
            cancel_flag.clone(),
            progress_cb,
        )
        .await;

        if let Ok(mut map) = self.active_cancels.lock() {
            map.remove(&job.id);
        }

        match result {
            Ok(outcome) => {
                if let Ok(mut map) = self.job_auth.lock() {
                    map.remove(&job.id);
                }
                self.db.finish_job(
                    &job.id,
                    "complete",
                    Some(&outcome.file_path),
                    outcome.file_size,
                    Some(&outcome.title),
                    None,
                    None,
                );
            }
            Err(err) if err.cancelled => {
                // Respect already-committed pause vs cancel status.
                if let Ok(Some(cur)) = self.db.get_job(&job.id) {
                    if cur.status != "paused" && cur.status != "cancelled" {
                        self.db.finish_job(&job.id, "cancelled", None, None, None, None, None);
                    }
                }
            }
            Err(err) if err.code == "AUTH_REQUIRED" => {
                self.db.finish_job(
                    &job.id,
                    "waiting_for_auth",
                    None,
                    None,
                    None,
                    Some("AUTH_REQUIRED"),
                    Some(&err.message),
                );
            }
            Err(err) => {
                self.db.finish_job(
                    &job.id,
                    "failed",
                    None,
                    None,
                    None,
                    Some(err.code),
                    Some(&err.message),
                );
            }
        }
        self.emit_change("downloads");
    }

    pub fn cancel_active_worker(&self, job_id: &str) {
        if let Ok(map) = self.active_cancels.lock() {
            if let Some(flag) = map.get(job_id) {
                flag.store(true, Ordering::Release);
            }
        }
    }

    pub fn stop_all_workers(&self) {
        self.shutdown.store(true, Ordering::Release);
        if let Ok(map) = self.active_cancels.lock() {
            for flag in map.values() {
                flag.store(true, Ordering::Release);
            }
        }
        self.wakeup.notify_waiters();
    }

    pub async fn dispatch(&self, request: &Value) -> Value {
        let req_id = request.get("request_id").and_then(Value::as_str);
        let proto = request.get("protocol_version").and_then(Value::as_u64);
        if proto != Some(1) {
            return err_response(
                req_id,
                "APP_INCOMPATIBLE",
                "Update VidGrab and the browser extension to compatible versions",
                "local",
                json!({ "protocol_min": 1, "protocol_max": 1 }),
            );
        }
        let Some(request_id) = req_id else {
            return err_response(None, "BAD_REQUEST", "Missing request_id", "local", json!({}));
        };
        let Some(operation) = request.get("operation").and_then(Value::as_str) else {
            return err_response(Some(request_id), "BAD_REQUEST", "Missing operation", "local", json!({}));
        };
        let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
        let idempotency_key = request.get("idempotency_key").and_then(Value::as_str);

        match operation {
            "capabilities.get" => ok_response(
                request_id,
                json!({
                    "protocol_min": 1,
                    "protocol_max": 1,
                    "max_message_bytes": 65536,
                    "max_payload_bytes": 64512,
                    "fixture_only": false,
                    "instance_id": self.instance_id,
                    "paired_loopback": false,
                    "features": [
                        "settings.revisions",
                        "downloads.idempotency",
                        "downloads.source",
                        "events.snapshots",
                        "events.replay",
                        "downloads.actions",
                        "downloads.options",
                        "auth.scoped",
                        "auth.headers",
                        "auth.custom_headers",
                        "probes.http",
                        "probes.fresh",
                        "downloads.priority",
                        "downloads.schedule",
                        "downloads.pause_resume",
                        "downloads.history_delete",
                        "diagnostics.summary",
                        "settings.transliterate_bangla",
                        "engine.rust",
                        "engine.rust.dash",
                        "engine.rust.playlists"
                    ],
                    "component_versions": self.current_tools().versions,
                }),
            ),

            "settings.get" => match self.db.get_settings() {
                Ok(snap) => ok_response(request_id, serde_json::to_value(snap).unwrap_or_default()),
                Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
            },

            "settings.patch" => {
                let Some(key) = idempotency_key else {
                    return err_response(Some(request_id), "BAD_REQUEST", "idempotency_key is required", "local", json!({}));
                };
                let Some(expected_rev) = params.get("expected_revision").and_then(Value::as_u64) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "expected_revision is required", "local", json!({}));
                };
                let Some(patch) = params.get("patch").and_then(Value::as_object) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "patch object is required", "local", json!({}));
                };
                match self.db.patch_settings(expected_rev, patch, key) {
                    Ok(snap) => {
                        self.emit_change("settings");
                        ok_response(request_id, serde_json::to_value(snap).unwrap_or_default())
                    }
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "downloads.list" => {
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(25) as usize;
                let after = params.get("after").and_then(Value::as_str);
                let view = params.get("view").and_then(Value::as_str).unwrap_or("all");
                match self.db.list_downloads(limit, after, view) {
                    Ok(page) => ok_response(request_id, serde_json::to_value(page).unwrap_or_default()),
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "downloads.get" => {
                let Some(job_id) = params.get("job_id").and_then(Value::as_str) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "job_id is required", "local", json!({}));
                };
                match self.db.get_job(job_id) {
                    Ok(Some(job)) => ok_response(request_id, serde_json::to_value(job).unwrap_or_default()),
                    Ok(None) => err_response(Some(request_id), "NOT_FOUND", "The selected download no longer exists", "engine", json!({})),
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "downloads.clear_history" => {
                let Some(key) = idempotency_key else {
                    return err_response(Some(request_id), "BAD_REQUEST", "idempotency_key is required", "local", json!({}));
                };
                match self.db.clear_history(key) {
                    Ok(res) => {
                        self.emit_change("downloads");
                        ok_response(request_id, res)
                    }
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "events.read" => {
                let req_inst = params.get("instance_id").and_then(Value::as_str);
                let cursor = params.get("cursor").and_then(Value::as_u64).unwrap_or(0);
                let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                match self.db.read_events(&self.instance_id, req_inst, cursor, limit) {
                    Ok(batch) => ok_response(request_id, batch),
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "auth.create" => {
                let Some(key) = idempotency_key else {
                    return err_response(Some(request_id), "BAD_REQUEST", "idempotency_key is required", "local", json!({}));
                };
                let parsed: AuthCreateParams = match serde_json::from_value(params) {
                    Ok(p) => p,
                    Err(err) => {
                        return err_response(Some(request_id), "BAD_REQUEST", &format!("Invalid auth context: {err}"), "local", json!({}));
                    }
                };
                if let Some(ref jid) = parsed.job_id {
                    match self.db.get_job(jid) {
                        Ok(Some(job)) if job.url != parsed.url => {
                            return err_response(Some(request_id), "AUTH_CONTEXT_SCOPE", "The browser context belongs to different media", "engine", json!({}));
                        }
                        Ok(None) => {
                            return err_response(Some(request_id), "NOT_FOUND", "The selected download no longer exists", "engine", json!({}));
                        }
                        Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                        _ => {}
                    }
                }
                let res = self
                    .credentials
                    .lock()
                    .map_err(|_| AuthError::new("INTERNAL_ERROR", "Credential lock"))
                    .and_then(|mut store| store.create(parsed, key));
                match res {
                    Ok(auth_ref) => ok_response(request_id, serde_json::to_value(auth_ref).unwrap_or_default()),
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", json!({})),
                }
            }

            "probes.create" => {
                let Some(url) = params.get("url").and_then(Value::as_str) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "url is required", "local", json!({}));
                };
                if let Err(e) = validate_http_url(url) {
                    return err_response(Some(request_id), e.code, &e.message, "local", json!({}));
                }
                let auth_ref = params.get("auth_ref").and_then(Value::as_str);
                let job_id = params.get("job_id").and_then(Value::as_str);
                let auth = if let Some(ref_token) = auth_ref {
                    match self
                        .credentials
                        .lock()
                        .map_err(|_| AuthError::new("INTERNAL_ERROR", "Credential lock"))
                        .and_then(|mut s| s.resolve(ref_token, url, job_id))
                    {
                        Ok(ctx) => Some(ctx),
                        Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", json!({})),
                    }
                } else {
                    None
                };
                let format_limit = params.get("format_limit").and_then(Value::as_u64).unwrap_or(50).clamp(1, 100) as usize;
                let entry_limit = params.get("entry_limit").and_then(Value::as_u64).unwrap_or(25).clamp(1, 128) as usize;
                let extractor = is_extractor_site(url);
                let mut active_tools = self.ensure_tools_for_request(url, extractor, false).await;
                let first_try = probe_media(&self.client, url, auth.as_ref(), &active_tools, &self.temp_dir, format_limit, entry_limit).await;
                let final_res = match first_try {
                    Err(ref e) if e.code == "UNSUPPORTED_MEDIA" && active_tools.ytdlp.is_none() && auto_tools_allowed_for_url(url) => {
                        active_tools = self.ensure_tools_for_request(url, true, false).await;
                        if active_tools.ytdlp.is_some() {
                            probe_media(&self.client, url, auth.as_ref(), &active_tools, &self.temp_dir, format_limit, entry_limit).await
                        } else {
                            first_try
                        }
                    }
                    other => other,
                };
                match final_res {
                    Ok(res) => ok_response(request_id, res),
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "upstream", json!({})),
                }
            }

            "downloads.enqueue" => {
                let Some(key) = idempotency_key else {
                    return err_response(Some(request_id), "BAD_REQUEST", "idempotency_key is required", "local", json!({}));
                };
                let Some(url) = params.get("url").and_then(Value::as_str) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "url is required", "local", json!({}));
                };
                if let Err(e) = validate_http_url(url) {
                    return err_response(Some(request_id), e.code, &e.message, "local", json!({}));
                }
                let defaults = match self.db.get_settings() {
                    Ok(s) => s.values,
                    Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                };
                let auth_ref = params.get("auth_ref").and_then(Value::as_str);
                let auth_ctx = if let Some(ref_token) = auth_ref {
                    match self
                        .credentials
                        .lock()
                        .map_err(|_| AuthError::new("INTERNAL_ERROR", "Credential lock"))
                        .and_then(|mut s| s.resolve(ref_token, url, None))
                    {
                        Ok(ctx) => Some(ctx),
                        Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", json!({})),
                    }
                } else {
                    None
                };

                let format_id = params
                    .get("format_id")
                    .and_then(Value::as_str)
                    .unwrap_or(&defaults.default_format);
                let title = params.get("title").and_then(Value::as_str);
                let thumbnail_url = params.get("thumbnail_url").and_then(Value::as_str);
                let audio_only = params.get("audio_only").and_then(Value::as_bool).unwrap_or(false);
                let audio_format = params.get("audio_format").and_then(Value::as_str).unwrap_or("mp3");
                let priority = params.get("priority").and_then(Value::as_i64).unwrap_or(0).clamp(-10, 10);
                let scheduled_at = params.get("scheduled_at").and_then(Value::as_str);
                let mut opts = params.get("options").cloned().unwrap_or_else(|| json!({}));
                if let Some(obj) = opts.as_object_mut() {
                    obj.insert("audio_only".into(), json!(audio_only));
                    obj.insert("audio_format".into(), json!(audio_format));
                }
                let playlist_items = opts.get("playlist_items").and_then(Value::as_str);
                let is_playlist = opts.get("is_playlist").and_then(Value::as_bool).unwrap_or(false)
                    || playlist_items.is_some();
                if is_playlist {
                    if let Err(err) = parse_playlist_selection(playlist_items) {
                        return err_response(Some(request_id), err.code, &err.message, "local", json!({}));
                    }
                }
                let job_kind = if is_playlist { "playlist" } else { "media" };

                match self.db.enqueue(
                    key,
                    &params,
                    url,
                    format_id,
                    title,
                    thumbnail_url,
                    &opts,
                    priority,
                    scheduled_at,
                    auth_ctx.is_some(),
                    job_kind,
                ) {
                    Ok((job_id, created)) => {
                        if created {
                            if let Some(ctx) = auth_ctx {
                                if let Ok(mut map) = self.job_auth.lock() {
                                    map.insert(job_id.clone(), ctx);
                                }
                            }
                            self.emit_change("downloads");
                            self.wakeup.notify_one();
                        }
                        ok_response(request_id, json!({ "job_id": job_id }))
                    }
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "downloads.action" | "downloads.authenticate" => {
                let Some(key) = idempotency_key else {
                    return err_response(Some(request_id), "BAD_REQUEST", "idempotency_key is required", "local", json!({}));
                };
                let Some(job_id) = params.get("job_id").and_then(Value::as_str) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "job_id is required", "local", json!({}));
                };
                let Some(expected_rev) = params.get("expected_revision").and_then(Value::as_u64) else {
                    return err_response(Some(request_id), "BAD_REQUEST", "expected_revision is required", "local", json!({}));
                };
                let action = if operation == "downloads.authenticate" {
                    "authenticate"
                } else {
                    match params.get("action").and_then(Value::as_str) {
                        Some(a) => a,
                        None => return err_response(Some(request_id), "BAD_REQUEST", "action is required", "local", json!({})),
                    }
                };
                let priority = params.get("priority").and_then(Value::as_i64);
                let scheduled_at = params.get("scheduled_at").and_then(Value::as_str);

                if let Some(auth_ref) = params.get("auth_ref").and_then(Value::as_str) {
                    let job = match self.db.get_job(job_id) {
                        Ok(Some(j)) => j,
                        Ok(None) => return err_response(Some(request_id), "NOT_FOUND", "Download not found", "engine", json!({})),
                        Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                    };
                    let ctx = match self
                        .credentials
                        .lock()
                        .map_err(|_| AuthError::new("INTERNAL_ERROR", "Credential lock"))
                        .and_then(|mut s| s.resolve(auth_ref, &job.url, Some(job_id)))
                    {
                        Ok(c) => c,
                        Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", json!({})),
                    };
                    if let Ok(mut map) = self.job_auth.lock() {
                        map.insert(job_id.to_owned(), ctx);
                    }
                }

                if matches!(action, "cancel" | "pause") {
                    self.cancel_active_worker(job_id);
                    if action == "cancel" {
                        for cid in self.db.unfinished_child_ids(job_id) {
                            self.cancel_active_worker(&cid);
                        }
                    }
                }

                match self.db.apply_action(key, job_id, expected_rev, action, priority, scheduled_at) {
                    Ok(res) => {
                        self.emit_change("downloads");
                        if matches!(action, "resume" | "retry" | "authenticate" | "set_schedule" | "set_priority") {
                            self.wakeup.notify_one();
                        }
                        ok_response(request_id, res)
                    }
                    Err(e) => err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                }
            }

            "diagnostics.get" => {
                let settings = match self.db.get_settings() {
                    Ok(s) => s.values,
                    Err(e) => return err_response(Some(request_id), e.code, &e.message, "engine", e.details),
                };
                let download_dir = PathBuf::from(&settings.download_dir);
                let writable = check_dir_writable(&download_dir);
                let disk_free = available_disk_bytes(&download_dir);
                let counts = self.db.counts();
                let recent_errors = self.db.recent_errors();
                let refreshed_tools = self.refresh_tools();
                ok_response(
                    request_id,
                    json!({
                        "instance_id": self.instance_id,
                        "schema_version": SCHEMA_VERSION,
                        "media_mode": "ordinary",
                        "download_dir": settings.download_dir,
                        "download_dir_writable": writable,
                        "disk_free_bytes": disk_free,
                        "component_versions": refreshed_tools.versions,
                        "component_checks": refreshed_tools.checks,
                        "counts": counts,
                        "recent_errors": recent_errors,
                    }),
                )
            }

            _ => err_response(
                Some(request_id),
                "UNSUPPORTED_OPERATION",
                "This operation is unavailable in this contract",
                "local",
                json!({}),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_internal_error_codes_to_protocol_v1_enum() {
        assert_eq!(normalize_v1_error_code("NOT_FOUND"), "NOT_FOUND");
        assert_eq!(normalize_v1_error_code("AUTH_REQUIRED"), "AUTH_REQUIRED");
        assert_eq!(normalize_v1_error_code("COMPONENT_MISSING"), "ENGINE_UNAVAILABLE");
        assert_eq!(normalize_v1_error_code("DRM_PROTECTED"), "UNSUPPORTED_MEDIA");
        assert_eq!(normalize_v1_error_code("PLAYLIST_UNSUPPORTED"), "UNSUPPORTED_MEDIA");
        assert_eq!(normalize_v1_error_code("CANCELLED"), "STATE_CONFLICT");
        assert_eq!(normalize_v1_error_code("ADMISSION_LIMITED"), "RATE_LIMITED");
        assert_eq!(normalize_v1_error_code("UNKNOWN_SOMETHING"), "INTERNAL_ERROR");

        let reply = err_response(Some("req-1"), "COMPONENT_MISSING", "missing", "invalid", json!({}));
        assert_eq!(reply["ok"], false);
        assert_eq!(reply["error"]["code"], "ENGINE_UNAVAILABLE");
        assert_eq!(reply["error"]["provenance"], "engine");
        assert_eq!(reply["error"]["retryable"], true);
    }
}
