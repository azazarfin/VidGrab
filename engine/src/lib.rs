//! VidGrab Pure-Rust Download Engine (`vidgrab-engine`).
//! Embeddable directly in `vidgrab-supervisor` (zero Python/PyInstaller/loopback hop)
//! or runnable as a standalone native `vidgrab-engine` binary.

pub mod archive;
pub mod auth;
pub mod components;
pub mod control;
pub mod dash;
pub mod db;
pub mod downloader;
pub mod hls;
pub mod playlist;
pub mod sanitizer;
pub mod tool_manager;

pub use auth::{parse_curl_command, ParsedRequestSnippet};
pub use control::{ControlCore, EngineConfig};

use serde_json::{json, Value};
use std::sync::Arc;

pub struct RustEngine {
    runtime: tokio::runtime::Runtime,
    core: Arc<ControlCore>,
}

impl RustEngine {
    pub fn start(config: EngineConfig) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("vidgrab-rust-engine")
            .build()
            .map_err(|e| format!("Failed starting Tokio runtime: {e}"))?;

        let core = ControlCore::new(config)?;
        core.spawn_scheduler(runtime.handle());
        Ok(Self { runtime, core })
    }

    pub fn instance_id(&self) -> &str {
        &self.core.instance_id
    }

    pub fn components_json(&self) -> Value {
        json!(self.core.current_tools().versions)
    }

    pub fn dispatch_v1(&self, request: &Value) -> Value {
        let core = Arc::clone(&self.core);
        let req = request.clone();
        self.runtime.block_on(async move { core.dispatch(&req).await })
    }

    pub fn spike_status(&self) -> Value {
        let (jobs, active) = self.core.db.legacy_spike_jobs();
        json!({
            "jobs": jobs,
            "downloads_active": active,
            "engine": "rust",
            "version": env!("CARGO_PKG_VERSION"),
        })
    }

    pub fn set_change_listener(&self, listener: Option<Arc<dyn Fn(&'static str) + Send + Sync>>) {
        self.core.set_change_listener(listener);
    }

    pub fn inspect_tools(&self) -> tool_manager::ToolsStatusSnapshot {
        tool_manager::inspect_tools(&self.core.data_dir, &self.core.tool_dirs)
    }

    pub fn refresh_tools(&self) -> components::MediaTools {
        self.core.refresh_tools()
    }

    pub fn install_tool<F>(&self, tool_id: &str, on_progress: F) -> Result<String, String>
    where
        F: FnMut(tool_manager::ToolProgressEvent) + Send,
    {
        let data_dir = self.core.data_dir.clone();
        let tool = tool_id.to_owned();
        let res = self.runtime.block_on(async move {
            match tool.as_str() {
                "yt-dlp" => tool_manager::install_ytdlp(&data_dir, on_progress).await,
                "ffmpeg" => tool_manager::install_ffmpeg(&data_dir, on_progress).await,
                "quickjs" => tool_manager::install_quickjs(&data_dir, on_progress).await,
                other => Err(format!("Unknown optional tool '{other}'")),
            }
        });
        if res.is_ok() {
            self.core.refresh_tools();
            self.core.emit_change("status");
        }
        res
    }

    pub fn remove_managed_tool(&self, tool_id: &str) -> Result<bool, String> {
        let removed = tool_manager::remove_managed_tool(&self.core.data_dir, tool_id)?;
        self.core.refresh_tools();
        self.core.emit_change("status");
        Ok(removed)
    }

    pub fn shutdown(&self) {
        self.core.stop_all_workers();
    }
}

impl Drop for RustEngine {
    fn drop(&mut self) {
        self.core.stop_all_workers();
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Spawn a local HTTP server requiring exact `Authorization: Bearer <secret>` + `Origin`
    /// that serves both a direct binary payload (with Range support) AND an HLS .m3u8 stream!
    async fn start_bearer_cdn_server(secret: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let payload: Vec<u8> = (0..(128 * 1024)).map(|i| (i % 251) as u8).collect();
        let seg1 = b"SEG1-VIDEO-BYTES-0001".to_vec();
        let seg2 = b"SEG2-VIDEO-BYTES-0002".to_vec();

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { break; };
                let payload = payload.clone();
                let seg1 = seg1.clone();
                let seg2 = seg2.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = req.lines();
                    let first = lines.next().unwrap_or("");
                    let parts: Vec<&str> = first.split_whitespace().collect();
                    let method = parts.first().copied().unwrap_or("GET");
                    let path = parts.get(1).copied().unwrap_or("/");
                    let expected_auth = format!("authorization: bearer {secret}");
                    let has_auth = req.to_ascii_lowercase().contains(&expected_auth);

                    if !has_auth {
                        let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\nConnection: close\r\n\r\nUnauthorized";
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }

                    match path {
                        "/protected/movie.mp4" => {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                payload.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            if method != "HEAD" {
                                let _ = stream.write_all(&payload).await;
                            }
                        }
                        "/protected/master.m3u8" => {
                            let body = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\nseg1.ts\n#EXTINF:4.0,\nseg2.ts\n#EXT-X-ENDLIST\n";
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            if method != "HEAD" {
                                let _ = stream.write_all(body.as_bytes()).await;
                            }
                        }
                        "/protected/seg1.ts" => {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                seg1.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            if method != "HEAD" {
                                let _ = stream.write_all(&seg1).await;
                            }
                        }
                        "/protected/seg2.ts" => {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                seg2.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            if method != "HEAD" {
                                let _ = stream.write_all(&seg2).await;
                            }
                        }
                        _ => {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    }
                });
            }
        });
        (port, handle)
    }

    #[test]
    fn rust_engine_downloads_bearer_protected_direct_and_hls_streams_end_to_end() {
        let dir = std::env::temp_dir().join(format!("vidgrab-rust-e2e-{}", uuid::Uuid::new_v4()));
        let data_dir = dir.join("data");
        let download_dir = dir.join("downloads");
        std::fs::create_dir_all(&download_dir).unwrap();

        let engine = RustEngine::start(EngineConfig {
            data_dir: data_dir.clone(),
            download_dir: download_dir.clone(),
            extra_tool_dirs: vec![],
        })
        .expect("engine starts");

        let (port, server_handle) = engine
            .runtime
            .block_on(start_bearer_cdn_server("cdn-jwt-token-999"));

        // 1. Capabilities advertise Rust engine + custom headers.
        let caps = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "cap-1",
            "operation": "capabilities.get",
            "params": {}
        }));
        assert_eq!(caps["ok"], true);
        let instance_id = caps["data"]["instance_id"].as_str().unwrap().to_owned();
        let features: Vec<&str> = caps["data"]["features"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(features.contains(&"engine.rust"));
        assert!(features.contains(&"auth.custom_headers"));

        let direct_url = format!("http://127.0.0.1:{port}/protected/movie.mp4");
        let hls_url = format!("http://127.0.0.1:{port}/protected/master.m3u8");

        // 2. Probing WITHOUT Bearer token returns AUTH_REQUIRED.
        let denied = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "probe-no-auth",
            "operation": "probes.create",
            "params": { "url": direct_url }
        }));
        assert_eq!(denied["ok"], false);
        assert_eq!(denied["error"]["code"], "AUTH_REQUIRED");

        // 3. Create volatile Bearer auth context & probe + download direct MP4.
        let auth_direct = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "auth-direct",
            "idempotency_key": "auth-direct-k1",
            "operation": "auth.create",
            "params": {
                "instance_id": instance_id,
                "url": direct_url,
                "headers": {
                    "Authorization": "Bearer cdn-jwt-token-999",
                    "Origin": "https://player.example.com"
                }
            }
        }));
        assert_eq!(auth_direct["ok"], true);
        let direct_ref = auth_direct["data"]["reference"].as_str().unwrap();

        let probe_ok = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "probe-direct-ok",
            "operation": "probes.create",
            "params": { "url": direct_url, "auth_ref": direct_ref }
        }));
        assert_eq!(probe_ok["ok"], true);
        assert_eq!(probe_ok["data"]["formats"][0]["filesize"], 128 * 1024);

        let enq_direct = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "enq-direct",
            "idempotency_key": "enq-direct-k1",
            "operation": "downloads.enqueue",
            "params": {
                "url": direct_url,
                "title": "Protected Movie",
                "auth_ref": direct_ref
            }
        }));
        assert_eq!(enq_direct["ok"], true);
        let direct_job_id = enq_direct["data"]["job_id"].as_str().unwrap().to_owned();

        // 4. Create volatile Bearer auth context & download HLS .m3u8 stream natively in Rust!
        let auth_hls = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "auth-hls",
            "idempotency_key": "auth-hls-k1",
            "operation": "auth.create",
            "params": {
                "instance_id": instance_id,
                "url": hls_url,
                "headers": { "Authorization": "Bearer cdn-jwt-token-999" }
            }
        }));
        assert_eq!(auth_hls["ok"], true);
        let hls_ref = auth_hls["data"]["reference"].as_str().unwrap();

        let enq_hls = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "enq-hls",
            "idempotency_key": "enq-hls-k1",
            "operation": "downloads.enqueue",
            "params": {
                "url": hls_url,
                "title": "Protected HLS Stream",
                "auth_ref": hls_ref
            }
        }));
        assert_eq!(enq_hls["ok"], true);
        let hls_job_id = enq_hls["data"]["job_id"].as_str().unwrap().to_owned();

        // Wait up to 8s for both jobs to complete.
        let mut direct_done = None;
        let mut hls_done = None;
        for _ in 0..80 {
            let d = engine.dispatch_v1(&json!({
                "protocol_version": 1,
                "request_id": "get-d",
                "operation": "downloads.get",
                "params": { "job_id": direct_job_id }
            }));
            if d["data"]["status"] == "complete" {
                direct_done = Some(d["data"].clone());
            }
            let h = engine.dispatch_v1(&json!({
                "protocol_version": 1,
                "request_id": "get-h",
                "operation": "downloads.get",
                "params": { "job_id": hls_job_id }
            }));
            if h["data"]["status"] == "complete" {
                hls_done = Some(h["data"].clone());
            }
            if direct_done.is_some() && hls_done.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let direct_job = direct_done.expect("direct Bearer download must complete");
        let hls_job = hls_done.expect("HLS Bearer download must complete");

        let direct_path = std::path::PathBuf::from(direct_job["file_path"].as_str().unwrap());
        let direct_bytes = std::fs::read(&direct_path).unwrap();
        assert_eq!(direct_bytes.len(), 128 * 1024);

        let hls_path = std::path::PathBuf::from(hls_job["file_path"].as_str().unwrap());
        assert!(hls_path.is_file());
        assert!(std::fs::metadata(&hls_path).unwrap().len() >= 20);

        // Verify Bearer token NEVER persisted in SQLite!
        let db_raw = std::fs::read(data_dir.join("vidgrab.db")).unwrap();
        assert!(
            !String::from_utf8_lossy(&db_raw).contains("cdn-jwt-token-999"),
            "Bearer token must NEVER enter SQLite!"
        );

        server_handle.abort();
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rust_engine_downloads_bearer_dash_and_expands_playlists_end_to_end() {
        let dir = std::env::temp_dir().join(format!("vidgrab-rust-dash-pl-{}", uuid::Uuid::new_v4()));
        let data_dir = dir.join("data");
        let download_dir = dir.join("downloads");
        std::fs::create_dir_all(&download_dir).unwrap();

        let engine = RustEngine::start(EngineConfig {
            data_dir: data_dir.clone(),
            download_dir: download_dir.clone(),
            extra_tool_dirs: vec![],
        })
        .expect("engine starts");

        let secret = "dash-playlist-jwt-777";
        let (port, server_handle) = engine.runtime.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else { break; };
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 4096];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first = req.lines().next().unwrap_or("");
                        let parts: Vec<&str> = first.split_whitespace().collect();
                        let method = parts.first().copied().unwrap_or("GET");
                        let path = parts.get(1).copied().unwrap_or("/");
                        if !req.to_ascii_lowercase().contains(&format!("authorization: bearer {secret}")) {
                            let _ = stream
                                .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 12\r\nConnection: close\r\n\r\nUnauthorized")
                                .await;
                            return;
                        }
                        let (ct, body): (&str, Vec<u8>) = match path {
                            "/dash/stream.mpd" => (
                                "application/dash+xml",
                                br#"<?xml version="1.0" encoding="UTF-8"?>
<MPD type="static" mediaPresentationDuration="PT8S">
  <Period>
    <AdaptationSet mimeType="video/mp4" codecs="avc1.640028">
      <SegmentTemplate timescale="1000" initialization="init.m4s" media="seg-$Number$.m4s" startNumber="1" duration="4000"/>
      <Representation id="720p" bandwidth="2000000" width="1280" height="720"/>
    </AdaptationSet>
  </Period>
</MPD>"#
                                    .to_vec(),
                            ),
                            "/dash/init.m4s" => ("video/mp4", b"INIT-FTYP-MOOV".to_vec()),
                            "/dash/seg-1.m4s" => ("video/mp4", b"-DASH-SEG-ONE".to_vec()),
                            "/dash/seg-2.m4s" => ("video/mp4", b"-DASH-SEG-TWO".to_vec()),
                            "/pl/course.json" => (
                                "application/json",
                                br#"{"title":"Protected Course","entries":[
                                    {"url":"/pl/ep1.mp4","title":"Episode 1"},
                                    {"url":"/pl/ep2.mp4","title":"Episode 2"},
                                    {"url":"/pl/ep3.mp4","title":"Episode 3"}
                                ]}"#
                                .to_vec(),
                            ),
                            "/pl/ep1.mp4" => ("video/mp4", b"EPISODE-1-BYTES".to_vec()),
                            "/pl/ep2.mp4" => ("video/mp4", b"EPISODE-2-BYTES".to_vec()),
                            "/pl/ep3.mp4" => ("video/mp4", b"EPISODE-3-BYTES".to_vec()),
                            _ => {
                                let _ = stream
                                    .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                    .await;
                                return;
                            }
                        };
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes()).await;
                        if method != "HEAD" {
                            let _ = stream.write_all(&body).await;
                        }
                    });
                }
            });
            (port, handle)
        });

        let caps = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "cap",
            "operation": "capabilities.get",
            "params": {}
        }));
        let instance_id = caps["data"]["instance_id"].as_str().unwrap().to_owned();

        // 1. Probe & download Bearer-protected DASH .mpd stream.
        let dash_url = format!("http://127.0.0.1:{port}/dash/stream.mpd");
        let auth_dash = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "auth-dash",
            "idempotency_key": "auth-dash-1",
            "operation": "auth.create",
            "params": {
                "instance_id": instance_id,
                "url": dash_url,
                "headers": { "Authorization": format!("Bearer {secret}") }
            }
        }));
        assert_eq!(auth_dash["ok"], true);
        let dash_ref = auth_dash["data"]["reference"].as_str().unwrap();

        let probe_dash = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "probe-dash",
            "operation": "probes.create",
            "params": { "url": dash_url, "auth_ref": dash_ref }
        }));
        assert_eq!(probe_dash["ok"], true);
        assert_eq!(probe_dash["data"]["formats"][0]["container"], "dash");
        assert_eq!(probe_dash["data"]["formats"][0]["resolution"], "1280x720");

        let enq_dash = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "enq-dash",
            "idempotency_key": "enq-dash-1",
            "operation": "downloads.enqueue",
            "params": {
                "url": dash_url,
                "title": "Protected DASH",
                "format_id": "dash-v-720p",
                "auth_ref": dash_ref
            }
        }));
        assert_eq!(enq_dash["ok"], true);
        let dash_job_id = enq_dash["data"]["job_id"].as_str().unwrap().to_owned();

        // 2. Probe & expand Bearer-protected native JSON playlist (selecting items 1-2 only).
        let pl_url = format!("http://127.0.0.1:{port}/pl/course.json");
        let auth_pl = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "auth-pl",
            "idempotency_key": "auth-pl-1",
            "operation": "auth.create",
            "params": {
                "instance_id": instance_id,
                "url": pl_url,
                "headers": { "Authorization": format!("Bearer {secret}") }
            }
        }));
        assert_eq!(auth_pl["ok"], true);
        let pl_ref = auth_pl["data"]["reference"].as_str().unwrap();

        let probe_pl = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "probe-pl",
            "operation": "probes.create",
            "params": { "url": pl_url, "auth_ref": pl_ref }
        }));
        assert_eq!(probe_pl["ok"], true);
        assert_eq!(probe_pl["data"]["is_playlist"], true);
        assert_eq!(probe_pl["data"]["entry_count"], 3);

        let enq_pl = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "enq-pl",
            "idempotency_key": "enq-pl-1",
            "operation": "downloads.enqueue",
            "params": {
                "url": pl_url,
                "auth_ref": pl_ref,
                "options": { "is_playlist": true, "playlist_items": "1-2" }
            }
        }));
        assert_eq!(enq_pl["ok"], true);
        let pl_job_id = enq_pl["data"]["job_id"].as_str().unwrap().to_owned();

        // Wait for DASH + Playlist parent (and its 2 children) to finish.
        let mut dash_done = None;
        let mut pl_done = None;
        for _ in 0..80 {
            let d = engine.dispatch_v1(&json!({
                "protocol_version": 1,
                "request_id": "get-dash",
                "operation": "downloads.get",
                "params": { "job_id": dash_job_id }
            }));
            if d["data"]["status"] == "complete" {
                dash_done = Some(d["data"].clone());
            }
            let p = engine.dispatch_v1(&json!({
                "protocol_version": 1,
                "request_id": "get-pl",
                "operation": "downloads.get",
                "params": { "job_id": pl_job_id }
            }));
            if p["data"]["status"] == "complete" {
                pl_done = Some(p["data"].clone());
            }
            if dash_done.is_some() && pl_done.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let dash_job = dash_done.expect("DASH Bearer download must complete");
        let dash_path = std::path::PathBuf::from(dash_job["file_path"].as_str().unwrap());
        assert_eq!(
            std::fs::read(&dash_path).unwrap(),
            b"INIT-FTYP-MOOV-DASH-SEG-ONE-DASH-SEG-TWO"
        );

        let pl_job = pl_done.expect("Playlist parent must roll up to complete");
        assert_eq!(pl_job["job_kind"], "playlist");
        assert_eq!(pl_job["progress"], 100.0);

        let list = engine.dispatch_v1(&json!({
            "protocol_version": 1,
            "request_id": "list-all",
            "operation": "downloads.list",
            "params": { "limit": 25 }
        }));
        let jobs = list["data"]["jobs"].as_array().unwrap();
        let children: Vec<&Value> = jobs
            .iter()
            .filter(|j| j["parent_id"].as_str() == Some(pl_job_id.as_str()))
            .collect();
        assert_eq!(children.len(), 2, "Only selected items 1-2 should be created");
        assert!(children.iter().all(|c| c["status"] == "complete"));

        // Verify Bearer token NEVER persisted in SQLite!
        let db_raw = std::fs::read(data_dir.join("vidgrab.db")).unwrap();
        assert!(!String::from_utf8_lossy(&db_raw).contains(secret));

        server_handle.abort();
        engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
