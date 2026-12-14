//! P02 ownership spike with private Linux, macOS, and Windows kernel boundaries.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
compile_error!("VidGrab supervisor supports Linux, macOS, and Windows");

mod engine;
pub mod contract;
#[cfg(unix)]
mod linux_process;
#[cfg(windows)]
pub mod windows;
pub mod installation;
pub mod legacy;
pub mod protocol;
pub mod transport;
pub mod updates;
pub use vidgrab_engine::{parse_curl_command, tool_manager, ParsedRequestSnippet};

use engine::Engine;
use serde::Deserialize;
use std::borrow::Cow;
use std::fs::{self, File, TryLockError};
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io::{self, Read, Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::UnixListener as Listener;
#[cfg(windows)]
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
#[cfg(windows)]
use windows::PipeListener as Listener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};
use std::time::Duration;

pub fn strip_windows_verbatim_prefix(raw: &str) -> Cow<'_, str> {
    if let Some(rest) = raw.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return Cow::Owned(format!(r"\\{unc}"));
        }
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return Cow::Borrowed(rest);
        }
    }
    Cow::Borrowed(raw)
}

pub fn normalize_windows_shell_path(path: &Path) -> PathBuf {
    path.to_str()
        .map(|raw| PathBuf::from(strip_windows_verbatim_prefix(raw).as_ref()))
        .unwrap_or_else(|| path.to_path_buf())
}

fn is_word_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn has_sensitive_header_kv(line: &str) -> bool {
    const KEYS: &[&str] = &[
        "proxy-authorization",
        "authorization",
        "set-cookie",
        "cookies",
        "cookie",
        "referer",
        "user-agent",
        "user_agent",
        "http-headers",
        "http_headers",
        "request-headers",
        "request_headers",
        "headers",
        "auth-ref",
        "auth_ref",
        "probe-id",
        "probe_id",
        "credential-url",
        "credential_url",
    ];
    let bytes = line.as_bytes();
    let lower = line.to_ascii_lowercase();
    for key in KEYS {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find(key) {
            let start = search_from + rel;
            let end = start + key.len();
            let boundary_ok = start == 0 || !is_word_char(bytes[start - 1]);
            if boundary_ok {
                let mut idx = end;
                if idx < bytes.len() && (bytes[idx] == b'\'' || bytes[idx] == b'"') {
                    idx += 1;
                }
                while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
                    idx += 1;
                }
                if idx < bytes.len() && (bytes[idx] == b':' || bytes[idx] == b'=') {
                    return true;
                }
            }
            search_from = start + 1;
        }
    }
    false
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len() && haystack.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

pub fn redact_diagnostic_line(line: &str) -> String {
    if has_sensitive_header_kv(line) {
        return "Request details omitted from diagnostics".to_owned();
    }
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len().min(512));
    let mut i = 0usize;
    while i < line.len() {
        let rest = &line[i..];
        let boundary = i == 0 || !is_word_char(bytes[i - 1]);
        if boundary
            && (starts_with_ignore_ascii_case(rest, "https://")
                || starts_with_ignore_ascii_case(rest, "http://")
                || starts_with_ignore_ascii_case(rest, "https%3a%2f%2f")
                || starts_with_ignore_ascii_case(rest, "http%3a%2f%2f"))
        {
            out.push_str("[redacted URL]");
            while i < line.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            continue;
        }
        if boundary && starts_with_ignore_ascii_case(rest, "bearer") {
            let after_kw = i + 6;
            if after_kw < line.len() && bytes[after_kw].is_ascii_whitespace() {
                let mut k = after_kw;
                while k < line.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < line.len() {
                    out.push_str("Bearer [redacted]");
                    while k < line.len() && !bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    i = k;
                    continue;
                }
            }
        }
        let token_len = if boundary && starts_with_ignore_ascii_case(rest, "access_token") {
            Some(12)
        } else if boundary && starts_with_ignore_ascii_case(rest, "token") {
            Some(5)
        } else {
            None
        };
        if let Some(kw_len) = token_len {
            let mut k = i + kw_len;
            if k < line.len() && (bytes[k] == b'\'' || bytes[k] == b'"') {
                k += 1;
            }
            while k < line.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < line.len() && (bytes[k] == b':' || bytes[k] == b'=') {
                k += 1;
                while k < line.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < line.len() {
                    out.push_str("token=[redacted]");
                    while k < line.len() && !bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    i = k;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    if out.len() > 512 {
        let mut end = 512;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out
}

pub fn read_redacted_engine_log_tail(data_dir: &Path) -> Vec<String> {
    const MAX_TAIL_BYTES: u64 = 16 * 1024;
    const MAX_LINES: usize = 50;
    let log_path = data_dir.join("logs").join("engine.log");
    let Ok(sym_meta) = fs::symlink_metadata(&log_path) else {
        return Vec::new();
    };
    if sym_meta.is_symlink() || !sym_meta.is_file() {
        return Vec::new();
    }
    #[cfg(unix)]
    let mut file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(&log_path) {
        Ok(file) => file,
        Err(_) => return Vec::new(),
    };
    #[cfg(windows)]
    let mut file = {
        use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};
        let Ok(file) = std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&log_path) else {
            return Vec::new();
        };
        let Ok(meta) = file.metadata() else {
            return Vec::new();
        };
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 || !meta.is_file() {
            return Vec::new();
        }
        file
    };
    #[cfg(not(any(unix, windows)))]
    let mut file = match File::open(&log_path) {
        Ok(file) => file,
        Err(_) => return Vec::new(),
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    if !meta.is_file() {
        return Vec::new();
    }
    let start = meta.len().saturating_sub(MAX_TAIL_BYTES);
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut raw = Vec::new();
    if (&mut file).take(MAX_TAIL_BYTES + 1).read_to_end(&mut raw).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&raw);
    let slice = if start > 0 {
        match text.split_once('\n') {
            Some((_, rest)) => rest,
            None => text.as_ref(),
        }
    } else {
        text.as_ref()
    };
    let mut lines: Vec<String> = slice
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .take(MAX_LINES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(redact_diagnostic_line)
        .collect();
    lines.shrink_to_fit();
    lines
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub app: PathBuf,
    pub engine: PathBuf,
    pub data_dir: PathBuf,
    pub download_dir: PathBuf,
    pub chrome_origin: String,
    pub firefox_id: String,
}

impl Config {
    pub fn load(path: &Path) -> io::Result<Self> {
        let config: Self = serde_json::from_slice(&fs::read(path)?).map_err(io::Error::other)?;
        if [&config.app, &config.engine, &config.data_dir, &config.download_dir].iter().any(|path| !path.is_absolute()) {
            return Err(io::Error::other("Companion paths must be absolute"));
        }
        Ok(config)
    }
    pub fn ipc_dir(&self) -> PathBuf { self.data_dir.join("ipc") }
    pub fn socket_path(&self) -> PathBuf {
        #[cfg(unix)] { self.ipc_dir().join("control.sock") }
        #[cfg(windows)] { windows::pipe_path(&self.data_dir) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEvent {
    Activate,
    Stopped,
    EngineChanged(&'static str),
}

pub struct Owner {
    _lock: File,
    config: Config,
    listener: Listener,
    engine: Engine,
    stop: Arc<AtomicBool>,
    last_browser_handshake: Option<u64>,
}

impl Owner {
    pub fn start(config: Config) -> io::Result<Option<Self>> {
        fs::create_dir_all(&config.data_dir)?;
        let ipc = config.ipc_dir();
        #[cfg(unix)]
        let lock = {
            match fs::create_dir(&ipc) {
                Ok(()) => fs::set_permissions(&ipc, fs::Permissions::from_mode(0o700))?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(&ipc)?;
                    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o777 != 0o700 {
                        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "IPC directory must be private and owned by this user"));
                    }
                }
                Err(error) => return Err(error),
            }
            OpenOptions::new().create(true).truncate(false).read(true).write(true).mode(0o600).open(ipc.join("owner.lock"))?
        };
        #[cfg(windows)]
        let lock = { windows::private_directory(&ipc)?; windows::open_lock(&ipc.join("owner.lock"))? };
        match lock.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let socket = config.socket_path();
        #[cfg(unix)]
        if socket.exists() { fs::remove_file(&socket)?; }
        let listener = Listener::bind(&socket)?;
        #[cfg(unix)]
        {
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            // Orphaned descendants become reappable children of this Linux owner.
            #[cfg(target_os = "linux")]
            if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) } == -1 { return Err(io::Error::last_os_error()); }
        }
        Ok(Some(Self { _lock: lock, config, listener, engine: Engine::new(), stop: Arc::new(AtomicBool::new(false)), last_browser_handshake: None }))
    }

    pub fn stop_handle(&self) -> Arc<AtomicBool> { self.stop.clone() }

    pub fn run(mut self, notify: impl Fn(UiEvent) + Send + Sync + 'static) {
        const MAX_CONCURRENT_IPC_WORKERS: usize = 32;
        struct WorkerPermit(Arc<AtomicUsize>);
        impl Drop for WorkerPermit {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::AcqRel);
            }
        }
        let notify = Arc::new(notify);
        {
            let notify_engine = Arc::clone(&notify);
            self.engine.set_change_listener(Arc::new(move |topic| {
                notify_engine(UiEvent::EngineChanged(topic));
            }));
        }
        let external_active = Arc::new(AtomicBool::new(false));
        let in_flight_workers = Arc::new(AtomicUsize::new(0));
        let mut last_external_push = std::time::Instant::now();
        while !self.stop.load(Ordering::Acquire) {
            self.engine.tick(&self.config);
            if !self.engine.is_embedded()
                && self.engine.state == "ready"
                && external_active.load(Ordering::Acquire)
                && last_external_push.elapsed() >= Duration::from_millis(300)
            {
                last_external_push = std::time::Instant::now();
                notify(UiEvent::EngineChanged("downloads"));
            }
            match self.listener.accept() {
                Ok((mut connection, _)) => {
                    let result = (|| -> io::Result<()> {
                        connection.set_read_timeout(Some(Duration::from_secs(2)))?;
                        connection.set_write_timeout(Some(Duration::from_secs(2)))?;
                        if !transport::same_user(&connection)? { return Ok(()); }
                        let request: protocol::Request = match protocol::read_message(&mut connection)? {
                            Some(value) => value, None => return Ok(()),
                        };
                        if request.id == "native-handshake" {
                            self.last_browser_handshake = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .ok()
                                .map(|d| d.as_secs());
                            notify(UiEvent::EngineChanged("handshake"));
                        }
                        let handshake_ts = self.last_browser_handshake;
                        let with_handshake = move |mut data: serde_json::Value| {
                            if let Some(obj) = data.as_object_mut() {
                                obj.insert("last_browser_handshake".into(), serde_json::json!(handshake_ts));
                            }
                            data
                        };

                        // Offload concurrent runtime requests (probes.create, v1.request, status,
                        // fixture.download, update.check) onto bounded worker threads so a slow
                        // YouTube probe NEVER blocks desktop status polls or other browser tabs.
                        let is_valid = request.validate(false);
                        let can_offload = is_valid.is_ok()
                            && ((request.op == "v1.request"
                                && self.engine.state == "ready"
                                && self.engine.supports_protocol(1))
                                || (request.op == "status" && self.engine.state == "ready")
                                || (request.op == "fixture.download" && self.engine.state == "ready")
                                || request.op == "update.check");

                        if can_offload {
                            let prev = in_flight_workers.fetch_add(1, Ordering::AcqRel);
                            if prev < MAX_CONCURRENT_IPC_WORKERS {
                                let permit = WorkerPermit(Arc::clone(&in_flight_workers));
                                let client = self.engine.client(&self.config.data_dir);
                                let data_dir = self.config.data_dir.clone();
                                let engine_path = self.config.engine.clone();
                                let notify_worker = Arc::clone(&notify);
                                let ext_active = Arc::clone(&external_active);
                                let spawn_res = std::thread::Builder::new()
                                    .name("vidgrab-ipc-worker".to_owned())
                                    .spawn(move || {
                                        let _permit = permit;
                                        let response = if request.op == "update.check" {
                                            let url = request.params.get("url").and_then(serde_json::Value::as_str);
                                            let channel = request.params.get("channel").and_then(serde_json::Value::as_str);
                                            let snap = updates::check_for_updates(&data_dir, &engine_path, url, channel);
                                            protocol::success(&request, snap)
                                        } else if let Some(client) = client {
                                            match client.request(&request.op, &request.params) {
                                                Ok(data) => {
                                                    if request.op == "status" {
                                                        if let Some(active) = data.get("downloads_active").and_then(serde_json::Value::as_bool) {
                                                            let prev = ext_active.swap(active, Ordering::AcqRel);
                                                            if prev != active {
                                                                notify_worker(UiEvent::EngineChanged("downloads"));
                                                            }
                                                        }
                                                    } else if request.op == "v1.request" && !client.is_embedded {
                                                        if let Some(op_name) = request.params.get("operation").and_then(serde_json::Value::as_str) {
                                                            match op_name {
                                                                "downloads.enqueue" | "downloads.action" | "downloads.authenticate" | "downloads.clear_history" => {
                                                                    let activates_worker = op_name == "downloads.enqueue"
                                                                        || op_name == "downloads.authenticate"
                                                                        || (op_name == "downloads.action"
                                                                            && matches!(
                                                                                request.params.get("params").and_then(|p| p.get("action")).and_then(serde_json::Value::as_str),
                                                                                Some("resume" | "retry")
                                                                            ));
                                                                    if activates_worker {
                                                                        ext_active.store(true, Ordering::Release);
                                                                    }
                                                                    notify_worker(UiEvent::EngineChanged("downloads"));
                                                                }
                                                                "settings.patch" => {
                                                                    notify_worker(UiEvent::EngineChanged("settings"));
                                                                }
                                                                _ => {}
                                                            }
                                                        }
                                                    }
                                                    protocol::success(
                                                        &request,
                                                        if request.op == "status" { with_handshake(data) } else { data },
                                                    )
                                                }
                                                Err(_) => protocol::failure(Some(&request.id), "ENGINE_UNAVAILABLE"),
                                            }
                                        } else {
                                            protocol::failure(Some(&request.id), "ENGINE_UNAVAILABLE")
                                        };
                                        let _ = connection.set_write_timeout(Some(Duration::from_secs(2)));
                                        if let Err(error) = protocol::write_message(&mut connection, &response) {
                                            eprintln!("Companion IPC worker write failed: {error}");
                                        }
                                    });
                                if spawn_res.is_ok() {
                                    return Ok(());
                                }
                                // If spawning failed, `permit` dropped inside closure is not reached
                                // because spawn failed before moving closure; permit was already moved
                                // into closure and dropped with it on Err.
                                return Ok(());
                            } else {
                                in_flight_workers.fetch_sub(1, Ordering::AcqRel);
                                let resp = protocol::failure(Some(&request.id), "ENGINE_UNAVAILABLE");
                                connection.set_write_timeout(Some(Duration::from_secs(2)))?;
                                return protocol::write_message(&mut connection, &resp);
                            }
                        }

                        let response = if let Err(code) = is_valid {
                            protocol::failure(Some(&request.id), code)
                        } else if request.op == "quit" {
                            self.stop.store(true, Ordering::Release);
                            protocol::success(&request, self.engine.snapshot(&self.config.data_dir))
                        } else if request.op == "quit_if_idle" {
                            match self.engine.request("status", &Default::default(), &self.config.data_dir) {
                                Ok(data) if data.get("downloads_active").and_then(serde_json::Value::as_bool) == Some(false) => {
                                    self.stop.store(true, Ordering::Release);
                                    protocol::success(&request, data)
                                }
                                Ok(_) => protocol::failure(Some(&request.id), "DOWNLOADS_ACTIVE"),
                                Err(_) => protocol::failure(Some(&request.id), "ENGINE_UNAVAILABLE"),
                            }
                        } else if request.op == "activate" {
                            notify(UiEvent::Activate);
                            protocol::success(&request, self.engine.snapshot(&self.config.data_dir))
                        } else if request.op == "restart_engine" {
                            match self.engine.restart_now(&self.config) {
                                Ok(()) => protocol::success(&request, self.engine.snapshot(&self.config.data_dir)),
                                Err(_) => protocol::failure(Some(&request.id), "ENGINE_UNAVAILABLE"),
                            }
                        } else if request.op == "update.status" {
                            let state = updates::load_update_state(&self.config.data_dir);
                            protocol::success(&request, updates::status_snapshot(&self.config.data_dir, &state))
                        } else if request.op == "update.apply" {
                            let url = request.params.get("url").and_then(serde_json::Value::as_str);
                            let channel = request.params.get("channel").and_then(serde_json::Value::as_str);
                            let idle_ok = if self.engine.state == "failed" {
                                Ok(true)
                            } else {
                                match self.engine.request("status", &Default::default(), &self.config.data_dir) {
                                    Ok(data) if data.get("downloads_active").and_then(serde_json::Value::as_bool) == Some(false) => Ok(true),
                                    Ok(_) => Err("DOWNLOADS_ACTIVE"),
                                    Err(_) => Err("ENGINE_UNAVAILABLE"),
                                }
                            };
                            match idle_ok {
                                Err("DOWNLOADS_ACTIVE") => protocol::failure_message(
                                    Some(&request.id),
                                    "DOWNLOADS_ACTIVE",
                                    "Finish active downloads before applying a VidGrab update",
                                ),
                                Err(code) => protocol::failure(Some(&request.id), code),
                                Ok(_) => {
                                    let needs_stage = url.is_some()
                                        || updates::load_update_state(&self.config.data_dir).pending_bundle.is_none();
                                    let stage_res = if needs_stage {
                                        updates::stage_update_from_manifest_url(
                                            &self.config.data_dir,
                                            &self.config.engine,
                                            url,
                                            channel,
                                        ).map(|_| ())
                                    } else {
                                        Ok(())
                                    };
                                    if let Err(err) = stage_res {
                                        protocol::failure_message(Some(&request.id), "UPDATE_INVALID", &err)
                                    } else {
                                        self.engine.stop_cleanly();
                                        match updates::activate_pending_update(&self.config.data_dir) {
                                            Err(err) => {
                                                let _ = self.engine.restart_now(&self.config);
                                                protocol::failure_message(Some(&request.id), "UPDATE_FAILED", &err)
                                            }
                                            Ok(_) => match self.engine.restart_now(&self.config) {
                                                Ok(()) => {
                                                    let state = updates::load_update_state(&self.config.data_dir);
                                                    protocol::success(
                                                        &request,
                                                        updates::status_snapshot(&self.config.data_dir, &state),
                                                    )
                                                }
                                                Err(_) => {
                                                    let state = updates::load_update_state(&self.config.data_dir);
                                                    let msg = state.rollback_notice.as_deref().unwrap_or(
                                                        "Update failed verification and restored the previous working version.",
                                                    );
                                                    protocol::failure_message(Some(&request.id), "UPDATE_FAILED", msg)
                                                }
                                            },
                                        }
                                    }
                                }
                            }
                        } else if request.op == "update.rollback" {
                            let idle_ok = if self.engine.state == "failed" {
                                Ok(true)
                            } else {
                                match self.engine.request("status", &Default::default(), &self.config.data_dir) {
                                    Ok(data) if data.get("downloads_active").and_then(serde_json::Value::as_bool) == Some(false) => Ok(true),
                                    Ok(_) => Err("DOWNLOADS_ACTIVE"),
                                    Err(_) => Err("ENGINE_UNAVAILABLE"),
                                }
                            };
                            match idle_ok {
                                Err("DOWNLOADS_ACTIVE") => protocol::failure_message(
                                    Some(&request.id),
                                    "DOWNLOADS_ACTIVE",
                                    "Finish active downloads before rolling back VidGrab",
                                ),
                                Err(code) => protocol::failure(Some(&request.id), code),
                                Ok(_) => {
                                    self.engine.stop_cleanly();
                                    match updates::manual_rollback(&self.config.data_dir) {
                                        Err(err) => {
                                            let _ = self.engine.restart_now(&self.config);
                                            protocol::failure_message(Some(&request.id), "UPDATE_FAILED", &err)
                                        }
                                        Ok(_) => {
                                            let _ = self.engine.restart_now(&self.config);
                                            let state = updates::load_update_state(&self.config.data_dir);
                                            protocol::success(
                                                &request,
                                                updates::status_snapshot(&self.config.data_dir, &state),
                                            )
                                        }
                                    }
                                }
                            }
                        } else if request.op == "status" && self.engine.state != "ready" {
                            protocol::success(&request, with_handshake(self.engine.snapshot(&self.config.data_dir)))
                        } else if request.op == "v1.request" && self.engine.state == "ready" && !self.engine.supports_protocol(1) {
                            protocol::failure(Some(&request.id), "APP_INCOMPATIBLE")
                        } else {
                            match self.engine.request(&request.op, &request.params, &self.config.data_dir) {
                                Ok(data) => {
                                    if request.op == "status" {
                                        if let Some(active) = data.get("downloads_active").and_then(serde_json::Value::as_bool) {
                                            let prev = external_active.swap(active, Ordering::AcqRel);
                                            if prev != active {
                                                notify(UiEvent::EngineChanged("downloads"));
                                            }
                                        }
                                    }
                                    protocol::success(&request, if request.op == "status" { with_handshake(data) } else { data })
                                }
                                Err(_) => protocol::failure(Some(&request.id), "ENGINE_UNAVAILABLE"),
                            }
                        };
                        connection.set_write_timeout(Some(Duration::from_secs(2)))?;
                        protocol::write_message(&mut connection, &response)
                    })();
                    if let Err(error) = result { eprintln!("Companion IPC failed: {error}"); }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(25)),
                Err(error) => { eprintln!("Companion listener failed: {error}"); break; }
            }
        }
        self.engine.stop_cleanly();
        self.engine = Engine::new(); // Drop and reap the owned group before releasing the lock.
        #[cfg(unix)]
        let _ = fs::remove_file(self.config.socket_path());
        drop(self.listener);
        drop(self._lock);
        notify(UiEvent::Stopped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_verbatim_prefix_normalizes_drive_and_unc_paths() {
        assert_eq!(strip_windows_verbatim_prefix(r"\\?\C:\Users\Alice\video.mp4"), r"C:\Users\Alice\video.mp4");
        assert_eq!(strip_windows_verbatim_prefix(r"\\?\UNC\server\share\video.mp4"), r"\\server\share\video.mp4");
        assert_eq!(strip_windows_verbatim_prefix(r"C:\Users\Alice\video.mp4"), r"C:\Users\Alice\video.mp4");
        assert_eq!(
            normalize_windows_shell_path(Path::new(r"\\?\D:\Media\বাংলা.mp4")),
            PathBuf::from(r"D:\Media\বাংলা.mp4")
        );
    }

    #[test]
    fn read_redacted_engine_log_tail_bounds_lines_and_scrubs_secrets() {
        let dir = std::env::temp_dir().join(format!("vidgrab-log-tail-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let logs = dir.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let mut content = String::new();
        for idx in 0..65 {
            content.push_str(&format!("INFO line-{idx} https://example.com/watch?token=abc Bearer secret-tok token=xyz\n"));
        }
        content.push_str("DEBUG Authorization: Bearer supersecret\n");
        content.push_str("ERROR failed downloading বাংলা.mp4\n");
        fs::write(logs.join("engine.log"), content).unwrap();

        let tail = read_redacted_engine_log_tail(&dir);
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(tail.len(), 50);
        assert_eq!(tail[48], "Request details omitted from diagnostics");
        assert_eq!(tail[49], "ERROR failed downloading বাংলা.mp4");
        assert!(tail.iter().all(|line| !line.contains("secret-tok") && !line.contains("supersecret") && !line.contains("https://")));
        assert!(tail[0].contains("[redacted URL]") && tail[0].contains("Bearer [redacted]") && tail[0].contains("token=[redacted]"));
    }

    #[cfg(unix)]
    #[test]
    fn embedded_rust_engine_serves_v1_and_tracks_browser_handshake() {
        let base = if cfg!(target_os = "macos") { PathBuf::from("/tmp") } else { std::env::temp_dir() };
        let root = base.join(format!("vg-emb-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        let download_dir = root.join("downloads");
        fs::create_dir_all(&download_dir).unwrap();
        let config = Config {
            app: root.join("vidgrab-desktop"),
            engine: PathBuf::from("builtin"),
            data_dir: data_dir.clone(),
            download_dir,
            chrome_origin: installation::CHROME_ORIGIN.into(),
            firefox_id: installation::FIREFOX_ID.into(),
        };
        let owner = Owner::start(config.clone()).unwrap().expect("owner acquired");
        let stop = owner.stop_handle();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let handle = std::thread::spawn(move || {
            owner.run(move |ev| {
                if let Ok(mut list) = events_sink.lock() {
                    list.push(ev);
                }
            });
        });

        // Wait briefly for in-process Rust engine to reach ready state (usually <10ms).
        let mut ready = false;
        for _ in 0..40 {
            let req = protocol::Request {
                spike_version: 1,
                id: "desktop-status".into(),
                op: "status".into(),
                params: Default::default(),
            };
            if let Ok(resp) = transport::call(&config, &req) {
                if resp["data"]["state"] == "ready" && resp["data"]["engine_mode"] == "rust-embedded" {
                    assert!(resp["data"]["last_browser_handshake"].is_null());
                    ready = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(ready, "Embedded Rust engine should start immediately");

        // Simulate native-host handshake and verify live timestamp tracking.
        let hs = protocol::Request {
            spike_version: 1,
            id: "native-handshake".into(),
            op: "status".into(),
            params: Default::default(),
        };
        let hs_resp = transport::call(&config, &hs).unwrap();
        assert!(hs_resp["data"]["last_browser_handshake"].as_u64().is_some());

        // Issue a v1 capabilities.get request through the supervisor directly to embedded Rust engine.
        let v1_req = protocol::Request {
            spike_version: 1,
            id: "v1-cap".into(),
            op: "v1.request".into(),
            params: serde_json::json!({
                "protocol_version": 1,
                "request_id": "v1-cap",
                "operation": "capabilities.get",
                "params": {}
            }).as_object().unwrap().clone(),
        };
        let v1_resp = transport::call(&config, &v1_req).unwrap();
        assert_eq!(v1_resp["ok"], true);
        assert_eq!(v1_resp["data"]["ok"], true);
        let features = v1_resp["data"]["data"]["features"].as_array().unwrap();
        assert!(features.iter().any(|f| f == "engine.rust"));
        assert!(features.iter().any(|f| f == "auth.custom_headers"));

        // Verify typed v1 errors stay schema-valid and preserve their exact code (NOT ENGINE_UNAVAILABLE).
        let missing_req = protocol::Request {
            spike_version: 1,
            id: "v1-missing".into(),
            op: "v1.request".into(),
            params: serde_json::json!({
                "protocol_version": 1,
                "request_id": "v1-missing",
                "operation": "downloads.get",
                "params": {"job_id": "nonexistent-job-id"}
            }).as_object().unwrap().clone(),
        };
        let missing_resp = transport::call(&config, &missing_req).unwrap();
        assert_eq!(missing_resp["ok"], true);
        assert_eq!(missing_resp["data"]["ok"], false);
        assert_eq!(missing_resp["data"]["error"]["code"], "NOT_FOUND");
        assert!(contract::validate_response(&missing_resp["data"]));

        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        let recorded = events.lock().unwrap();
        assert!(recorded.contains(&UiEvent::EngineChanged("status")), "Expected status push event: {recorded:?}");
        assert!(recorded.contains(&UiEvent::EngineChanged("handshake")), "Expected handshake push event: {recorded:?}");
        assert!(recorded.contains(&UiEvent::Stopped));
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn slow_probe_does_not_block_concurrent_status_or_corrupt_typed_http_errors() {
        let base = if cfg!(target_os = "macos") { PathBuf::from("/tmp") } else { std::env::temp_dir() };
        let root = base.join(format!("vg-conc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let data_dir = root.join("data");
        let download_dir = root.join("downloads");
        fs::create_dir_all(&download_dir).unwrap();

        // Spawn a tiny mock external engine whose probes.create takes 700ms while status and
        // typed HTTP 404 NOT_FOUND responses return immediately.
        let mock_engine = root.join("mock-engine.py");
        fs::write(
            &mock_engine,
            r#"#!/usr/bin/env python3
import http.server, json, os, socketserver, sys, time

bootstrap = json.loads(sys.stdin.readline())
token = bootstrap["token"]

class ThreadingHTTPServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    def server_bind(self):
        # Skip HTTPServer's socket.getfqdn("127.0.0.1"), which can stall on macOS mDNS.
        socketserver.TCPServer.server_bind(self)
        self.server_name = "127.0.0.1"
        self.server_port = self.server_address[1]

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *args):
        pass
    def _send(self, code, payload):
        body = json.dumps(payload).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        if self.headers.get("Authorization") != f"Bearer {token}":
            return self._send(401, {"error": "unauthorized"})
        if self.path == "/health":
            return self._send(200, {"ok": True})
        if self.path == "/spike/status":
            return self._send(200, {"jobs": 0, "downloads_active": False})
        return self._send(404, {"error": "not found"})
    def do_POST(self):
        if self.headers.get("Authorization") != f"Bearer {token}":
            return self._send(401, {"error": "unauthorized"})
        length = int(self.headers.get("Content-Length", "0"))
        req = json.loads(self.rfile.read(length))
        rid = req.get("request_id", "r")
        op = req.get("operation", "")
        if op == "capabilities.get":
            return self._send(200, {
                "protocol_version": 1, "request_id": rid, "ok": True,
                "data": {
                    "protocol_min": 1, "protocol_max": 1,
                    "max_message_bytes": 65536, "max_payload_bytes": 64512,
                    "fixture_only": False, "instance_id": "mock-inst",
                    "paired_loopback": False, "features": ["probes.fresh"],
                    "component_versions": {"engine": "mock-1.0"}
                }
            })
        if op == "probes.create":
            time.sleep(0.75)
            return self._send(200, {
                "protocol_version": 1, "request_id": rid, "ok": True,
                "data": {
                    "probe_id": "mock-probe-1",
                    "url": req["params"]["url"],
                    "title": "Slow YouTube Video",
                    "thumbnail": None, "duration": 120.0, "uploader": "Mock",
                    "is_playlist": False, "entries": None, "formats": [],
                    "subtitles": None, "format_count": 0, "entry_count": 0,
                    "formats_truncated": False, "entries_truncated": False
                }
            })
        if op == "downloads.get":
            return self._send(404, {
                "protocol_version": 1, "request_id": rid, "ok": False,
                "error": {
                    "code": "NOT_FOUND", "message": "Download not found",
                    "retryable": False, "retry_at": None,
                    "request_id": rid, "provenance": "engine", "details": {}
                }
            })
        return self._send(400, {
            "protocol_version": 1, "request_id": rid, "ok": False,
            "error": {
                "code": "UNSUPPORTED_OPERATION", "message": "unsupported",
                "retryable": False, "retry_at": None,
                "request_id": rid, "provenance": "local", "details": {}
            }
        })

server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(json.dumps({"spike_version": 1, "port": server.server_address[1], "pid": os.getpid(), "components": {}}), flush=True)
server.serve_forever()
"#,
        )
        .unwrap();
        fs::set_permissions(&mock_engine, fs::Permissions::from_mode(0o700)).unwrap();

        let config = Config {
            app: root.join("vidgrab-desktop"),
            engine: mock_engine,
            data_dir: data_dir.clone(),
            download_dir,
            chrome_origin: installation::CHROME_ORIGIN.into(),
            firefox_id: installation::FIREFOX_ID.into(),
        };
        let owner = Owner::start(config.clone()).unwrap().expect("owner acquired");
        let stop = owner.stop_handle();
        let owner_thread = std::thread::spawn(move || owner.run(|_| {}));

        let mut ready = false;
        for _ in 0..80 {
            let req = protocol::Request {
                spike_version: 1,
                id: "wait-ready".into(),
                op: "status".into(),
                params: Default::default(),
            };
            if let Ok(resp) = transport::call(&config, &req) {
                if resp["data"]["state"] == "ready" {
                    ready = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ready, "Mock external engine should reach ready state");

        // Launch a 750ms probe on a background client thread.
        let probe_cfg = config.clone();
        let probe_thread = std::thread::spawn(move || {
            let probe_req = protocol::Request {
                spike_version: 1,
                id: "slow-probe".into(),
                op: "v1.request".into(),
                params: serde_json::json!({
                    "protocol_version": 1,
                    "request_id": "slow-probe",
                    "operation": "probes.create",
                    "params": {"url": "https://example.com/slow-video"}
                })
                .as_object()
                .unwrap()
                .clone(),
            };
            transport::call(&probe_cfg, &probe_req).unwrap()
        });

        // Give the probe time to enter the engine, then issue status + typed error concurrently.
        std::thread::sleep(Duration::from_millis(100));
        let status_started = std::time::Instant::now();
        let status_req = protocol::Request {
            spike_version: 1,
            id: "fast-status".into(),
            op: "status".into(),
            params: Default::default(),
        };
        let status_resp = transport::call(&config, &status_req).unwrap();
        let status_elapsed = status_started.elapsed();
        assert_eq!(status_resp["ok"], true);
        assert_eq!(status_resp["data"]["state"], "ready");
        assert!(
            status_elapsed < Duration::from_millis(450),
            "status request was head-of-line blocked by slow probe ({status_elapsed:?})"
        );

        let err_req = protocol::Request {
            spike_version: 1,
            id: "typed-404".into(),
            op: "v1.request".into(),
            params: serde_json::json!({
                "protocol_version": 1,
                "request_id": "typed-404",
                "operation": "downloads.get",
                "params": {"job_id": "does-not-exist"}
            })
            .as_object()
            .unwrap()
            .clone(),
        };
        let err_resp = transport::call(&config, &err_req).unwrap();
        assert_eq!(err_resp["ok"], true);
        assert_eq!(err_resp["data"]["ok"], false);
        assert_eq!(err_resp["data"]["error"]["code"], "NOT_FOUND");

        let probe_resp = probe_thread.join().unwrap();
        assert_eq!(probe_resp["ok"], true);
        assert_eq!(probe_resp["data"]["ok"], true);
        assert_eq!(probe_resp["data"]["data"]["title"], "Slow YouTube Video");

        stop.store(true, Ordering::Release);
        owner_thread.join().unwrap();
        let _ = fs::remove_dir_all(&root);
    }
}
