//! Standalone native `vidgrab-engine` binary (100% Pure Rust, zero Python runtime).
//! Speaks the exact supervisor stdin-bootstrap + authenticated loopback HTTP/1.1 contract.

use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use vidgrab_engine::{ControlCore, EngineConfig};

#[derive(Deserialize)]
struct Bootstrap {
    token: String,
    data_dir: PathBuf,
    download_dir: PathBuf,
}

fn http_status_for_v1_reply(reply: &Value) -> (u16, &'static str) {
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        return (200, "OK");
    }
    match reply.pointer("/error/code").and_then(Value::as_str).unwrap_or("") {
        "BAD_REQUEST" | "UNSUPPORTED_OPERATION" | "UNSUPPORTED_OPTION" | "APP_INCOMPATIBLE" => {
            (400, "Bad Request")
        }
        "UNAUTHORIZED" | "AUTH_REQUIRED" | "AUTH_CONTEXT_EXPIRED" | "AUTH_CONTEXT_SCOPE"
        | "BROWSER_CONTEXT_REQUIRED" | "BROWSER_CONTEXT_EXPIRED" => (401, "Unauthorized"),
        "ORIGIN_REJECTED" => (403, "Forbidden"),
        "NOT_FOUND" => (404, "Not Found"),
        "REVISION_CONFLICT" | "IDEMPOTENCY_CONFLICT" | "STATE_CONFLICT" | "PROBE_EXPIRED"
        | "PROBE_CONTEXT_SCOPE" | "RECEIPT_EXPIRED" => (409, "Conflict"),
        "MESSAGE_TOO_LARGE" => (413, "Payload Too Large"),
        "UNSUPPORTED_MEDIA" | "FORMAT_UNAVAILABLE" => (422, "Unprocessable Entity"),
        "RATE_LIMITED" | "CAPACITY_EXCEEDED" | "REQUEST_BUDGET_EXHAUSTED" => (429, "Too Many Requests"),
        "HTTP_ERROR" | "NETWORK_ERROR" => (502, "Bad Gateway"),
        "ENGINE_UNAVAILABLE" | "APP_UNAVAILABLE" | "APP_MISSING" | "BROWSER_DISCONNECTED"
        | "BROWSER_CONNECTION_UNAVAILABLE" => (503, "Service Unavailable"),
        _ => (500, "Internal Server Error"),
    }
}

async fn write_http_json(stream: &mut tokio::net::TcpStream, status: u16, reason: &str, body: &Value) {
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(header.as_bytes()).await;
    let _ = stream.write_all(&payload).await;
}

async fn handle_http_client(
    mut stream: tokio::net::TcpStream,
    core: Arc<ControlCore>,
    token: Arc<String>,
) {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let Ok(n) = stream.read(&mut chunk).await else { return; };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > 128 * 1024 {
            write_http_json(&mut stream, 413, "Payload Too Large", &json!({"error": "too large"})).await;
            return;
        }
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let (method, path, content_len, auth_header) = {
        let head_str = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = head_str.lines();
        let req_line = lines.next().unwrap_or("");
        let parts: Vec<&str> = req_line.split_whitespace().collect();
        if parts.len() < 2 {
            write_http_json(&mut stream, 400, "Bad Request", &json!({"error": "bad request"})).await;
            return;
        }
        let method = parts[0].to_owned();
        let path = parts[1].to_owned();

        let mut content_len: usize = 0;
        let mut auth_header: Option<String> = None;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                if kl == "content-length" {
                    content_len = v.trim().parse().unwrap_or(0);
                } else if kl == "authorization" {
                    auth_header = Some(v.trim().to_owned());
                }
            }
        }
        (method, path, content_len, auth_header)
    };

    let expected = format!("Bearer {}", token.as_str());
    if auth_header.as_deref() != Some(expected.as_str()) {
        write_http_json(&mut stream, 401, "Unauthorized", &json!({"error": "unauthorized"})).await;
        return;
    }

    if content_len > 128 * 1024 {
        write_http_json(&mut stream, 413, "Payload Too Large", &json!({"error": "body too large"})).await;
        return;
    }

    while buf.len() < header_end + content_len {
        let Ok(n) = stream.read(&mut chunk).await else { return; };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = &buf[header_end..(header_end + content_len).min(buf.len())];

    match (method.as_str(), path.as_str()) {
        ("GET", "/health") => {
            write_http_json(&mut stream, 200, "OK", &json!({"ok": true, "engine": "rust"})).await;
        }
        ("GET", "/spike/status") => {
            let (jobs, active) = core.db.legacy_spike_jobs();
            write_http_json(
                &mut stream,
                200,
                "OK",
                &json!({"jobs": jobs, "downloads_active": active}),
            )
            .await;
        }
        ("POST", "/v1/requests") => {
            let req_val: Value = match serde_json::from_slice(body_bytes) {
                Ok(v) => v,
                Err(_) => {
                    write_http_json(&mut stream, 400, "Bad Request", &json!({"ok": false})).await;
                    return;
                }
            };
            let reply = core.dispatch(&req_val).await;
            let (status_code, reason) = http_status_for_v1_reply(&reply);
            write_http_json(&mut stream, status_code, reason, &reply).await;
        }
        _ => {
            write_http_json(&mut stream, 404, "Not Found", &json!({"error": "not found"})).await;
        }
    }
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn run_fetch_update(args: &[String]) -> Result<(), String> {
    let url = flag_value(args, "--url").ok_or("Missing --url")?;
    let out = PathBuf::from(flag_value(args, "--out").ok_or("Missing --out")?);
    let max_bytes: u64 = flag_value(args, "--max-bytes")
        .and_then(|v| v.parse().ok())
        .unwrap_or(512 * 1024 * 1024);
    let timeout_secs: u64 = flag_value(args, "--timeout")
        .and_then(|v| v.parse().ok())
        .unwrap_or(30)
        .clamp(2, 300);

    if !(url.starts_with("https://") || url.starts_with("http://127.0.0.1:")) {
        return Err("Update URL must use HTTPS (or loopback HTTP for local testing)".to_owned());
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("Failed creating runtime: {e}"))?;

    rt.block_on(async move {
        use futures_util::StreamExt;
        use tokio::io::AsyncWriteExt;

        let client = reqwest::Client::builder()
            .user_agent(format!("VidGrab-Updater/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(std::time::Duration::from_secs(timeout_secs.min(15)))
            .timeout(std::time::Duration::from_secs(timeout_secs.max(30)))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| format!("Failed building HTTPS client: {e}"))?;

        let resp = client
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("Update server unreachable: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Update server returned HTTP {}", resp.status().as_u16()));
        }
        if let Some(len) = resp.content_length() {
            if len > max_bytes {
                return Err("Update payload exceeded maximum allowed size".to_owned());
            }
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Failed creating staging dir: {e}"))?;
        }
        let tmp = out.with_extension(format!("part-{}", std::process::id()));
        let mut file = tokio::fs::File::create(&tmp)
            .await
            .map_err(|e| format!("Failed creating staging file: {e}"))?;
        let mut stream = resp.bytes_stream();
        let mut written: u64 = 0;
        while let Some(chunk) = stream.next().await {
            let data = chunk.map_err(|e| format!("Download interrupted: {e}"))?;
            written = written.saturating_add(data.len() as u64);
            if written > max_bytes {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err("Update payload exceeded maximum allowed size".to_owned());
            }
            file.write_all(&data)
                .await
                .map_err(|e| format!("Failed writing update payload: {e}"))?;
        }
        file.flush().await.map_err(|e| format!("Flush failed: {e}"))?;
        drop(file);
        std::fs::rename(&tmp, &out).map_err(|e| format!("Failed finalizing update download: {e}"))?;
        Ok(())
    })
}

fn run_unpack_update(args: &[String]) -> Result<(), String> {
    let archive = PathBuf::from(flag_value(args, "--archive").ok_or("Missing --archive")?);
    let dest = PathBuf::from(flag_value(args, "--dest").ok_or("Missing --dest")?);
    let format = flag_value(args, "--format").unwrap_or_else(|| "tar".to_owned());
    match format.as_str() {
        "tar" => vidgrab_engine::archive::extract_tar_file(&archive, &dest).map(|_| ()),
        "tar.gz" | "tgz" => vidgrab_engine::archive::extract_tar_gz_file(&archive, &dest).map(|_| ()),
        "zip" => vidgrab_engine::archive::extract_zip_file(&archive, &dest).map(|_| ()),
        other => Err(format!("Unsupported update archive format '{other}'")),
    }
}

fn sidecar_dirs_from_exe() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.join("_internal/tools"));
            dirs.push(parent.to_path_buf());
        }
    }
    dirs
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--fetch-update") {
        if let Err(err) = run_fetch_update(&args) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--unpack-update") {
        if let Err(err) = run_unpack_update(&args) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--self-check") {
        let tools = vidgrab_engine::components::MediaTools::discover(&sidecar_dirs_from_exe());
        println!(
            "{}",
            json!({
                "spike_version": 1,
                "ok": true,
                "engine": "vidgrab-rust",
                "version": env!("CARGO_PKG_VERSION"),
                "components": tools.versions,
            })
        );
        return;
    }

    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).is_err() || line.trim().is_empty() {
        eprintln!("Missing bootstrap JSON line on stdin");
        std::process::exit(2);
    }
    let bootstrap: Bootstrap = match serde_json::from_str(&line) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Invalid bootstrap JSON: {err}");
            std::process::exit(2);
        }
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let mut extra_tool_dirs = vec![bootstrap.data_dir.join("tools")];
    extra_tool_dirs.extend(sidecar_dirs_from_exe());

    let core = ControlCore::new(EngineConfig {
        data_dir: bootstrap.data_dir,
        download_dir: bootstrap.download_dir,
        extra_tool_dirs,
    })
    .expect("initialize Rust engine");
    core.spawn_scheduler(rt.handle());

    let token = Arc::new(bootstrap.token);
    rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let ready = json!({
            "spike_version": 1,
            "port": port,
            "pid": std::process::id(),
            "components": core.current_tools().versions,
        });
        println!("{ready}");
        let _ = io::stdout().flush();

        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let c = Arc::clone(&core);
                    let t = Arc::clone(&token);
                    tokio::spawn(handle_http_client(stream, c, t));
                }
                Err(_) => break,
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_v1_replies_to_matching_http_status_codes() {
        assert_eq!(http_status_for_v1_reply(&json!({"ok": true})).0, 200);
        for (code, expected) in [
            ("BAD_REQUEST", 400),
            ("UNSUPPORTED_OPERATION", 400),
            ("AUTH_REQUIRED", 401),
            ("ORIGIN_REJECTED", 403),
            ("NOT_FOUND", 404),
            ("STATE_CONFLICT", 409),
            ("PROBE_EXPIRED", 409),
            ("MESSAGE_TOO_LARGE", 413),
            ("UNSUPPORTED_MEDIA", 422),
            ("FORMAT_UNAVAILABLE", 422),
            ("RATE_LIMITED", 429),
            ("NETWORK_ERROR", 502),
            ("ENGINE_UNAVAILABLE", 503),
            ("INTERNAL_ERROR", 500),
        ] {
            let reply = json!({
                "ok": false,
                "error": { "code": code }
            });
            assert_eq!(
                http_status_for_v1_reply(&reply).0,
                expected,
                "unexpected status for {code}"
            );
        }
    }
}
