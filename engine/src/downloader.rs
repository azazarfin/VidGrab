//! Pure-Rust multi-connection Range chunk HTTP downloader, native prober, and optional yt-dlp sidecar runner.

use crate::auth::AuthContext;
use crate::components::MediaTools;
use crate::dash::{download_dash_stream, is_dash_url, mpd_to_probe_formats, parse_mpd};
use crate::db::SettingsValues;
use crate::hls::{
    download_hls_stream, infer_hls_quality_hint, parse_m3u8, try_discover_parent_master,
    HlsVariant, ParsedPlaylist,
};
use crate::playlist::{parse_json_playlist, parse_m3u_playlist};
use crate::sanitizer::allocate_output_path;
use futures_util::StreamExt;
use reqwest::Client;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::fs::OpenOptions;
use tokio::io::{AsyncBufReadExt, AsyncSeekExt, AsyncWriteExt, BufReader, SeekFrom};
use url::Url;

#[derive(Clone, Debug)]
pub struct ProgressUpdate {
    pub status: &'static str,
    pub progress: f64,
    pub speed: f64,
    pub eta: Option<f64>,
    pub file_size: Option<u64>,
    pub title: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DownloadOutcome {
    pub file_path: String,
    pub file_size: Option<u64>,
    pub title: String,
}

#[derive(Clone, Debug)]
pub struct DownloadError {
    pub code: &'static str,
    pub message: String,
    pub cancelled: bool,
}

impl DownloadError {
    pub fn permanent(code: &'static str, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), cancelled: false }
    }
    pub fn auth_required(message: impl Into<String>) -> Self {
        Self { code: "AUTH_REQUIRED", message: message.into(), cancelled: false }
    }
    pub fn cancelled() -> Self {
        Self { code: "CANCELLED", message: "Download cancelled".into(), cancelled: true }
    }
}

pub fn build_http_client() -> Result<Client, String> {
    Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .user_agent(format!("VidGrab/{}", env!("CARGO_PKG_VERSION")))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| format!("Failed building HTTP client: {e}"))
}

pub fn is_hls_url(url: &str, content_type: Option<&str>) -> bool {
    let lower_path = Url::parse(url)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    if lower_path.ends_with(".m3u8") || lower_path.ends_with(".m3u") {
        return true;
    }
    if let Some(ct) = content_type {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("mpegurl") || ct.contains("vnd.apple.mpegurl") {
            return true;
        }
    }
    false
}

pub fn is_extractor_site(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else { return false; };
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    const EXTRACTOR_HOSTS: &[&str] = &[
        "youtube.com", "youtu.be", "music.youtube.com",
        "vimeo.com", "player.vimeo.com",
        "tiktok.com", "instagram.com",
        "twitter.com", "x.com", "twitch.tv", "clips.twitch.tv",
        "dailymotion.com", "facebook.com", "fb.watch", "reddit.com", "v.redd.it",
        "soundcloud.com", "bilibili.com", "rumble.com", "kick.com",
    ];
    EXTRACTOR_HOSTS.iter().any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

fn infer_title_and_ext(url: &str, content_type: Option<&str>, content_disposition: Option<&str>) -> (String, String) {
    // Check Content-Disposition filename=...
    if let Some(cd) = content_disposition {
        for part in cd.split(';') {
            let trimmed = part.trim();
            if let Some(val) = trimmed.strip_prefix("filename=").or_else(|| trimmed.strip_prefix("FILENAME=")) {
                let clean = val.trim_matches('"').trim();
                if let Some((stem, ext)) = clean.rsplit_once('.') {
                    if !stem.is_empty() && ext.len() <= 8 {
                        return (stem.to_owned(), ext.to_ascii_lowercase());
                    }
                }
                if !clean.is_empty() {
                    return (clean.to_owned(), "mp4".to_owned());
                }
            }
        }
    }
    let parsed = Url::parse(url).ok();
    let seg = parsed
        .as_ref()
        .and_then(|u| u.path_segments())
        .and_then(|mut s| s.next_back())
        .filter(|s| !s.is_empty())
        .unwrap_or("video");
    let decoded = seg.replace("%20", " ");
    if let Some((stem, ext)) = decoded.rsplit_once('.') {
        let lower_ext = ext.to_ascii_lowercase();
        if matches!(
            lower_ext.as_str(),
            "mp4" | "mkv" | "webm" | "mov" | "avi" | "mp3" | "m4a" | "wav" | "flac" | "opus" | "ogg" | "ts" | "m3u8" | "mpd"
        ) {
            return (
                if stem.is_empty() { "video".to_owned() } else { stem.to_owned() },
                if lower_ext == "m3u8" || lower_ext == "mpd" { "mp4".to_owned() } else { lower_ext },
            );
        }
    }
    let ext = match content_type.map(|c| c.split(';').next().unwrap_or("").trim().to_ascii_lowercase()).as_deref() {
        Some("video/mp4") => "mp4",
        Some("video/webm") => "webm",
        Some("video/x-matroska") => "mkv",
        Some("video/quicktime") => "mov",
        Some("audio/mpeg") => "mp3",
        Some("audio/mp4") | Some("audio/x-m4a") => "m4a",
        Some("audio/wav") | Some("audio/x-wav") => "wav",
        Some("audio/flac") => "flac",
        Some("audio/ogg") => "ogg",
        _ => "mp4",
    };
    let stem = if decoded.is_empty() || decoded == "/" {
        parsed.and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_else(|| "media".to_owned())
    } else {
        decoded
    };
    (stem, ext.to_owned())
}

fn split_hls_codecs(codecs: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(raw) = codecs.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    let mut video = Vec::new();
    let mut audio = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let lower = part.to_ascii_lowercase();
        if lower.starts_with("mp4a")
            || lower.starts_with("opus")
            || lower.starts_with("ac-3")
            || lower.starts_with("ec-3")
            || lower.starts_with("flac")
            || lower.starts_with("vorbis")
            || lower.starts_with("mp3")
        {
            audio.push(part);
        } else {
            video.push(part);
        }
    }
    let vcodec = (!video.is_empty()).then(|| video.join(","));
    let acodec = (!audio.is_empty()).then(|| audio.join(","));
    (vcodec, acodec)
}

fn push_hls_variant_formats(variants: Vec<HlsVariant>, format_limit: usize, formats: &mut Vec<Value>) {
    for v in variants.into_iter().take(format_limit) {
        let (vcodec, acodec) = split_hls_codecs(v.codecs.as_deref());
        formats.push(json!({
            "format_id": v.format_id,
            "ext": "mp4",
            "resolution": v.resolution.unwrap_or_else(|| "HLS stream".to_owned()),
            "filesize": null,
            "filesize_approx": null,
            "vcodec": vcodec,
            "acodec": acodec,
            "fps": v.fps,
            "tbr": (v.bandwidth as f64) / 1000.0,
            "container": "hls",
        }));
    }
}

/// Probe media formats using native Rust HTTP/HLS first, falling back to yt-dlp for extractor sites.
pub async fn probe_media(
    client: &Client,
    url: &str,
    auth: Option<&AuthContext>,
    tools: &MediaTools,
    temp_dir: &Path,
    format_limit: usize,
    entry_limit: usize,
) -> Result<Value, DownloadError> {
    if is_extractor_site(url) {
        if let Some(ref ytdlp) = tools.ytdlp {
            return probe_with_ytdlp(ytdlp, tools, url, auth, temp_dir, format_limit, entry_limit).await;
        }
    }

    // Try fast native Rust HTTP/HLS probe first.
    let mut head_req = client.head(url);
    if let Some(ctx) = auth {
        head_req = head_req.headers(ctx.build_headers_for_url(url));
    }
    let probe_resp = match head_req.send().await {
        Ok(resp) if resp.status().as_u16() == 405 || resp.status().as_u16() == 501 => {
            let mut get_req = client.get(url).header(reqwest::header::RANGE, "bytes=0-0");
            if let Some(ctx) = auth {
                get_req = get_req.headers(ctx.build_headers_for_url(url));
            }
            get_req.send().await
        }
        other => other,
    };

    if let Ok(resp) = probe_resp {
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(DownloadError::auth_required(format!(
                "Server returned HTTP {status} — attach a Bearer token, custom headers, or browser cookies"
            )));
        }
        if status == 429 {
            return Err(DownloadError::permanent("RATE_LIMITED", "Media server returned HTTP 429"));
        }
        if status >= 400 {
            if let Some(ref ytdlp) = tools.ytdlp {
                return probe_with_ytdlp(ytdlp, tools, url, auth, temp_dir, format_limit, entry_limit).await;
            }
            return Err(DownloadError::permanent("HTTP_ERROR", format!("Media server returned HTTP {status}")));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_disp = resp
            .headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let content_len = resp
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());

        // Native DASH (.mpd) manifest probe!
        if is_dash_url(url, content_type.as_deref()) {
            let mut req = client.get(url);
            if let Some(ctx) = auth {
                req = req.headers(ctx.build_headers_for_url(url));
            }
            let manifest_resp = req
                .send()
                .await
                .map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
            let effective_url = manifest_resp.url().to_string();
            let body = manifest_resp
                .text()
                .await
                .map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
            let (title, _) = infer_title_and_ext(url, content_type.as_deref(), content_disp.as_deref());
            let parsed = parse_mpd(&effective_url, &body)?;
            let formats = mpd_to_probe_formats(&parsed, format_limit);
            let count = formats.len();
            return Ok(json!({
                "probe_id": format!("rust-probe-{}", uuid::Uuid::new_v4()),
                "url": url,
                "title": title,
                "thumbnail": null,
                "duration": parsed.duration_secs,
                "uploader": Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)),
                "is_playlist": false,
                "entries": null,
                "formats": formats,
                "subtitles": null,
                "format_count": count,
                "entry_count": 0,
                "formats_truncated": false,
                "entries_truncated": false,
            }));
        }

        // Native HLS playlist (or non-HLS multi-item M3U playlist) probe!
        if is_hls_url(url, content_type.as_deref()) {
            let mut req = client.get(url);
            if let Some(ctx) = auth {
                req = req.headers(ctx.build_headers_for_url(url));
            }
            let manifest_resp = req
                .send()
                .await
                .map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
            let effective_url = manifest_resp.url().to_string();
            let body = manifest_resp
                .text()
                .await
                .map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
            let (title, _) = infer_title_and_ext(url, content_type.as_deref(), content_disp.as_deref());
            if let Some(m3u_pl) = parse_m3u_playlist(&effective_url, &body) {
                let total_entries = m3u_pl.entries.len();
                let entries: Vec<Value> = m3u_pl
                    .entries
                    .into_iter()
                    .take(entry_limit)
                    .map(|e| {
                        json!({
                            "id": format!("entry-{}", e.position),
                            "title": e.title.unwrap_or_else(|| format!("Item {}", e.position)),
                            "duration": e.duration,
                            "thumbnail": e.thumbnail_url,
                            "url": e.url,
                        })
                    })
                    .collect();
                return Ok(json!({
                    "probe_id": format!("rust-probe-{}", uuid::Uuid::new_v4()),
                    "url": url,
                    "title": m3u_pl.title.unwrap_or(title),
                    "thumbnail": null,
                    "duration": null,
                    "uploader": m3u_pl.uploader,
                    "is_playlist": true,
                    "entries": entries,
                    "formats": null,
                    "subtitles": null,
                    "format_count": 0,
                    "entry_count": total_entries,
                    "formats_truncated": false,
                    "entries_truncated": total_entries > entry_limit,
                }));
            }
            let parsed = parse_m3u8(&effective_url, &body)?;
            let mut formats = Vec::new();
            let mut duration: Option<f64> = None;
            match parsed {
                ParsedPlaylist::Master { variants } => {
                    push_hls_variant_formats(variants, format_limit, &mut formats);
                }
                ParsedPlaylist::Media { total_duration, .. } => {
                    duration = Some(total_duration);
                    let never_cancelled = AtomicBool::new(false);
                    if let Some(parent_variants) =
                        try_discover_parent_master(client, &effective_url, auth, &never_cancelled).await
                    {
                        push_hls_variant_formats(parent_variants, format_limit, &mut formats);
                    } else {
                        let resolution_label = infer_hls_quality_hint(&effective_url)
                            .map(|q| format!("{q} (HLS single variant)"))
                            .unwrap_or_else(|| "HLS stream".to_owned());
                        formats.push(json!({
                            "format_id": "hls-native",
                            "ext": "mp4",
                            "resolution": resolution_label,
                            "filesize": null,
                            "filesize_approx": null,
                            "vcodec": null,
                            "acodec": null,
                            "fps": null,
                            "tbr": null,
                            "container": "hls",
                        }));
                    }
                }
            }
            let count = formats.len();
            return Ok(json!({
                "probe_id": format!("rust-probe-{}", uuid::Uuid::new_v4()),
                "url": url,
                "title": title,
                "thumbnail": null,
                "duration": duration,
                "uploader": Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)),
                "is_playlist": false,
                "entries": null,
                "formats": formats,
                "subtitles": null,
                "format_count": count,
                "entry_count": 0,
                "formats_truncated": false,
                "entries_truncated": false,
            }));
        }

        // Native JSON playlist probe (e.g. CDN/API playlist manifests).
        if content_type
            .as_deref()
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("application/json"))
        {
            let mut req = client.get(url);
            if let Some(ctx) = auth {
                req = req.headers(ctx.build_headers_for_url(url));
            }
            if let Ok(resp_body) = req.send().await {
                if let Ok(text) = resp_body.text().await {
                    if let Some(pl) = parse_json_playlist(url, &text) {
                        let total_entries = pl.entries.len();
                        let entries: Vec<Value> = pl
                            .entries
                            .into_iter()
                            .take(entry_limit)
                            .map(|e| {
                                json!({
                                    "id": format!("entry-{}", e.position),
                                    "title": e.title.unwrap_or_else(|| format!("Item {}", e.position)),
                                    "duration": e.duration,
                                    "thumbnail": e.thumbnail_url,
                                    "url": e.url,
                                })
                            })
                            .collect();
                        let (fallback_title, _) = infer_title_and_ext(url, content_type.as_deref(), content_disp.as_deref());
                        return Ok(json!({
                            "probe_id": format!("rust-probe-{}", uuid::Uuid::new_v4()),
                            "url": url,
                            "title": pl.title.unwrap_or(fallback_title),
                            "thumbnail": null,
                            "duration": null,
                            "uploader": pl.uploader.or_else(|| Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned))),
                            "is_playlist": true,
                            "entries": entries,
                            "formats": null,
                            "subtitles": null,
                            "format_count": 0,
                            "entry_count": total_entries,
                            "formats_truncated": false,
                            "entries_truncated": total_entries > entry_limit,
                        }));
                    }
                }
            }
        }

        // Direct downloadable media (video/*, audio/*, application/octet-stream).
        let is_direct = content_type.as_deref().is_some_and(|ct| {
            let ct = ct.to_ascii_lowercase();
            ct.starts_with("video/") || ct.starts_with("audio/") || ct.starts_with("application/octet-stream")
        });
        if is_direct {
            let (title, ext) = infer_title_and_ext(url, content_type.as_deref(), content_disp.as_deref());
            let formats = vec![json!({
                "format_id": "direct",
                "ext": ext,
                "resolution": if content_type.as_deref().unwrap_or("").starts_with("audio/") { "audio only" } else { "direct stream" },
                "filesize": content_len,
                "filesize_approx": null,
                "vcodec": null,
                "acodec": null,
                "fps": null,
                "tbr": null,
                "container": ext,
            })];
            return Ok(json!({
                "probe_id": format!("rust-probe-{}", uuid::Uuid::new_v4()),
                "url": url,
                "title": title,
                "thumbnail": null,
                "duration": null,
                "uploader": Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_owned)),
                "is_playlist": false,
                "entries": null,
                "formats": formats,
                "subtitles": null,
                "format_count": 1,
                "entry_count": 0,
                "formats_truncated": false,
                "entries_truncated": false,
            }));
        }
    }

    // Fallback to yt-dlp for HTML pages / complex extractors.
    if let Some(ref ytdlp) = tools.ytdlp {
        return probe_with_ytdlp(ytdlp, tools, url, auth, temp_dir, format_limit, entry_limit).await;
    }

    Err(DownloadError::permanent(
        "UNSUPPORTED_MEDIA",
        "URL is not a direct video/HLS/DASH stream and yt-dlp is not installed",
    ))
}

fn attach_ytdlp_auth(cmd: &mut tokio::process::Command, auth: Option<&AuthContext>, cookie_file: Option<&Path>) {
    if let Some(ctx) = auth {
        if let Some(ref ua) = ctx.user_agent {
            cmd.args(["--user-agent", ua]);
        }
        if let Some(ref referer) = ctx.referer {
            cmd.args(["--referer", referer]);
        }
        for (k, v) in &ctx.headers {
            cmd.arg("--add-header").arg(format!("{k}:{v}"));
        }
    }
    if let Some(cf) = cookie_file {
        cmd.arg("--cookies").arg(cf);
    }
}

async fn write_temp_cookie_file(auth: Option<&AuthContext>, temp_dir: &Path) -> Option<PathBuf> {
    let text = auth?.netscape_cookies()?;
    let _ = tokio::fs::create_dir_all(temp_dir).await;
    let path = temp_dir.join(format!("cookies-{}.txt", uuid::Uuid::new_v4()));
    if tokio::fs::write(&path, text).await.is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Some(path)
    } else {
        None
    }
}

async fn probe_with_ytdlp(
    ytdlp: &Path,
    tools: &MediaTools,
    url: &str,
    auth: Option<&AuthContext>,
    temp_dir: &Path,
    format_limit: usize,
    entry_limit: usize,
) -> Result<Value, DownloadError> {
    let cookie_file = write_temp_cookie_file(auth, temp_dir).await;
    let mut cmd = tools.build_ytdlp_command(ytdlp);
    cmd.kill_on_drop(true);
    cmd.args([
        "--dump-single-json",
        "--flat-playlist",
        "--no-warnings",
        "--skip-download",
        "--socket-timeout",
        "15",
    ]);
    tools.apply_ytdlp_runtime_env(&mut cmd);
    attach_ytdlp_auth(&mut cmd, auth, cookie_file.as_deref());
    cmd.arg(url);

    let output = match tokio::time::timeout(Duration::from_secs(35), cmd.output()).await {
        Ok(res) => res,
        Err(_) => {
            if let Some(ref cf) = cookie_file {
                let _ = tokio::fs::remove_file(cf).await;
            }
            return Err(DownloadError::permanent(
                "NETWORK_ERROR",
                "Timed out inspecting media URL — retry or check your connection",
            ));
        }
    };
    if let Some(ref cf) = cookie_file {
        let _ = tokio::fs::remove_file(cf).await;
    }

    let output = output.map_err(|e| DownloadError::permanent("COMPONENT_MISSING", e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let lower = stderr.to_ascii_lowercase();
        if stderr.contains("401") || stderr.contains("403") || lower.contains("sign in") {
            return Err(DownloadError::auth_required(
                "Authentication required (share cookies or Bearer token)",
            ));
        }
        if stderr.contains("429") || lower.contains("too many requests") {
            return Err(DownloadError::permanent(
                "RATE_LIMITED",
                "Rate limited by media server — wait a moment and try again",
            ));
        }
        let raw_line = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("yt-dlp failed to inspect this URL")
            .trim();
        let clean_line = raw_line
            .strip_prefix("ERROR:")
            .unwrap_or(raw_line)
            .trim()
            .chars()
            .take(300)
            .collect::<String>();
        if lower.contains("timed out")
            || lower.contains("failed to resolve")
            || lower.contains("unable to download webpage")
            || lower.contains("connection reset")
        {
            return Err(DownloadError::permanent("NETWORK_ERROR", clean_line));
        }
        return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", clean_line));
    }

    let info: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", format!("Invalid yt-dlp JSON: {e}")))?;

    Ok(build_probe_result_from_ytdlp_json(
        url,
        &info,
        format_limit,
        entry_limit,
    ))
}

const MAX_PROBE_JSON_BYTES: usize = 56_000;
const MAX_SAFE_JSON_INT: u64 = 9_007_199_254_740_991;

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn non_neg_f64(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

fn safe_u64(value: Option<&Value>) -> Option<u64> {
    let raw = value?;
    if let Some(u) = raw.as_u64() {
        return Some(u.min(MAX_SAFE_JSON_INT));
    }
    raw.as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| (v as u64).min(MAX_SAFE_JSON_INT))
}

fn bounded_str(value: Option<&Value>, max_chars: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(|s| truncate_chars(s, max_chars))
}

fn build_probe_result_from_ytdlp_json(
    url: &str,
    info: &Value,
    format_limit: usize,
    entry_limit: usize,
) -> Value {
    let is_playlist = info.get("_type").and_then(Value::as_str) == Some("playlist")
        || info.get("entries").and_then(Value::as_array).is_some();
    let title = truncate_chars(
        info.get("title")
            .and_then(Value::as_str)
            .unwrap_or("Inspected media"),
        512,
    );
    let safe_url = truncate_chars(url, 16_384);
    let thumbnail = info
        .get("thumbnail")
        .and_then(Value::as_str)
        .filter(|s| s.chars().count() <= 16_384)
        .map(str::to_owned);
    let duration = non_neg_f64(info.get("duration"));
    let uploader = bounded_str(info.get("uploader"), 512);
    let probe_id = format!("ytdlp-probe-{}", uuid::Uuid::new_v4());

    let mut formats = Vec::new();
    let mut format_count = 0usize;
    if !is_playlist {
        if let Some(raw_formats) = info.get("formats").and_then(Value::as_array) {
            format_count = raw_formats.len();
            for f in raw_formats.iter().rev().take(format_limit) {
                let Some(fid) = f.get("format_id").and_then(Value::as_str) else {
                    continue;
                };
                let ext = truncate_chars(f.get("ext").and_then(Value::as_str).unwrap_or("mp4"), 32);
                let res = bounded_str(f.get("resolution"), 128).or_else(|| {
                    f.get("height")
                        .and_then(Value::as_u64)
                        .map(|h| format!("{h}p"))
                });
                formats.push(json!({
                    "format_id": truncate_chars(fid, 1024),
                    "ext": ext,
                    "resolution": res,
                    "filesize": safe_u64(f.get("filesize")),
                    "filesize_approx": safe_u64(f.get("filesize_approx")),
                    "vcodec": bounded_str(f.get("vcodec"), 128),
                    "acodec": bounded_str(f.get("acodec"), 128),
                    "fps": non_neg_f64(f.get("fps")),
                    "tbr": non_neg_f64(f.get("tbr")),
                    "container": bounded_str(f.get("container"), 128),
                }));
            }
        }
    }

    let mut entries = Vec::new();
    let mut entry_count = 0usize;
    if is_playlist {
        if let Some(raw_entries) = info.get("entries").and_then(Value::as_array) {
            entry_count = raw_entries.len();
            for (idx, e) in raw_entries.iter().take(entry_limit).enumerate() {
                let e_url = e
                    .get("url")
                    .and_then(Value::as_str)
                    .or_else(|| e.get("webpage_url").and_then(Value::as_str))
                    .unwrap_or(url);
                let e_thumb = e
                    .get("thumbnail")
                    .and_then(Value::as_str)
                    .filter(|s| s.chars().count() <= 16_384)
                    .map(str::to_owned);
                entries.push(json!({
                    "id": bounded_str(e.get("id"), 256).unwrap_or_else(|| format!("entry-{}", idx + 1)),
                    "title": truncate_chars(e.get("title").and_then(Value::as_str).unwrap_or("Untitled"), 512),
                    "duration": non_neg_f64(e.get("duration")),
                    "thumbnail": e_thumb,
                    "url": truncate_chars(e_url, 16_384),
                }));
            }
        }
    }

    // Keep serialized probe payload safely under the 64 KiB IPC framing limit.
    let build_value = |fmts: &[Value], ents: &[Value]| -> Value {
        json!({
            "probe_id": &probe_id,
            "url": &safe_url,
            "title": &title,
            "thumbnail": &thumbnail,
            "duration": duration,
            "uploader": &uploader,
            "is_playlist": is_playlist,
            "entries": if is_playlist { Some(ents) } else { None },
            "formats": if !is_playlist { Some(fmts) } else { None },
            "subtitles": null,
            "format_count": format_count,
            "entry_count": entry_count,
            "formats_truncated": !is_playlist && format_count > fmts.len(),
            "entries_truncated": is_playlist && entry_count > ents.len(),
        })
    };

    let mut result = build_value(&formats, &entries);
    while serde_json::to_vec(&result)
        .map(|b| b.len() > MAX_PROBE_JSON_BYTES)
        .unwrap_or(false)
    {
        if is_playlist && entries.len() > 1 {
            let next_len = (entries.len() * 3) / 4;
            entries.truncate(next_len.max(1));
        } else if !is_playlist && formats.len() > 1 {
            let next_len = (formats.len() * 3) / 4;
            formats.truncate(next_len.max(1));
        } else {
            break;
        }
        result = build_value(&formats, &entries);
    }
    result
}

/// High-speed Pure-Rust direct HTTP download with parallel Range chunking and byte-accurate resume.
#[allow(clippy::too_many_arguments)]
pub async fn download_direct_http(
    client: &Client,
    url: &str,
    auth: Option<&AuthContext>,
    output_dir: &Path,
    temp_dir: &Path,
    job_id: &str,
    preferred_title: Option<&str>,
    transliterate_bangla: bool,
    threads: usize,
    speed_limit: u64,
    cancelled: Arc<AtomicBool>,
    progress_cb: Arc<dyn Fn(ProgressUpdate) + Send + Sync>,
) -> Result<DownloadOutcome, DownloadError> {
    let mut head_req = client.head(url);
    if let Some(ctx) = auth {
        head_req = head_req.headers(ctx.build_headers_for_url(url));
    }

    let mut total_size: Option<u64> = None;
    let mut accepts_ranges = false;
    let mut content_type: Option<String> = None;
    let mut content_disp: Option<String> = None;

    if let Ok(resp) = head_req.send().await {
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(DownloadError::auth_required(format!(
                "Server returned HTTP {status} (check Bearer token or cookies)"
            )));
        }
        if status < 400 {
            total_size = resp
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            accepts_ranges = resp
                .headers()
                .get(reqwest::header::ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.to_ascii_lowercase().contains("bytes"));
            content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            content_disp = resp
                .headers()
                .get(reqwest::header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
        }
    }

    let (inferred_title, ext) = infer_title_and_ext(url, content_type.as_deref(), content_disp.as_deref());
    let title = preferred_title
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(&inferred_title)
        .to_owned();

    tokio::fs::create_dir_all(temp_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    tokio::fs::create_dir_all(output_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

    let partial_path = temp_dir.join(format!("{job_id}.vgpart"));
    let start_time = Instant::now();

    // Use parallel multi-connection Range chunks when server supports it & file >= 2 MiB & no existing single-stream partial.
    let existing_partial_len = tokio::fs::metadata(&partial_path).await.map(|m| m.len()).unwrap_or(0);
    if accepts_ranges && threads > 1 && existing_partial_len == 0 && total_size.is_some_and(|sz| sz >= 2 * 1024 * 1024) {
        let total = total_size.unwrap();
        let workers = threads.clamp(2, 12);
        let chunk_size = total.div_ceil(workers as u64);

        // Pre-allocate target partial file.
        {
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&partial_path)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
            file.set_len(total)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        }

        let downloaded = Arc::new(AtomicU64::new(0));
        let mut handles = Vec::new();
        for idx in 0..workers {
            let start = idx as u64 * chunk_size;
            if start >= total {
                break;
            }
            let end = ((start + chunk_size) - 1).min(total - 1);
            let client = client.clone();
            let url = url.to_owned();
            let auth = auth.cloned();
            let partial_path = partial_path.clone();
            let cancelled = cancelled.clone();
            let downloaded = downloaded.clone();
            let progress_cb = progress_cb.clone();
            let per_worker_limit = if speed_limit > 0 { speed_limit / workers as u64 } else { 0 };
            let title_clone = title.clone();

            handles.push(tokio::spawn(async move {
                let mut req = client
                    .get(&url)
                    .header(reqwest::header::RANGE, format!("bytes={start}-{end}"));
                if let Some(ctx) = &auth {
                    req = req.headers(ctx.build_headers_for_url(&url));
                }
                let resp = req
                    .send()
                    .await
                    .map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
                let status = resp.status().as_u16();
                if status == 401 || status == 403 {
                    return Err(DownloadError::auth_required(format!("HTTP {status} fetching range chunk")));
                }
                if status != 206 && status != 200 {
                    return Err(DownloadError::permanent("HTTP_ERROR", format!("Unexpected HTTP {status}")));
                }

                let mut file = OpenOptions::new()
                    .write(true)
                    .open(&partial_path)
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                file.seek(SeekFrom::Start(start))
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

                let mut stream = resp.bytes_stream();
                let mut last_emit = Instant::now();
                let mut worker_bytes = 0u64;
                let worker_start = Instant::now();

                while let Some(chunk_res) = stream.next().await {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(DownloadError::cancelled());
                    }
                    let chunk = chunk_res.map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
                    file.write_all(&chunk)
                        .await
                        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                    let n = chunk.len() as u64;
                    worker_bytes += n;
                    let total_done = downloaded.fetch_add(n, Ordering::AcqRel) + n;

                    if per_worker_limit > 0 {
                        let expected_secs = worker_bytes as f64 / per_worker_limit as f64;
                        let actual_secs = worker_start.elapsed().as_secs_f64();
                        if expected_secs > actual_secs {
                            tokio::time::sleep(Duration::from_secs_f64((expected_secs - actual_secs).min(0.5))).await;
                        }
                    }

                    if last_emit.elapsed() >= Duration::from_millis(220) {
                        last_emit = Instant::now();
                        let elapsed = start_time.elapsed().as_secs_f64().max(0.05);
                        let speed = total_done as f64 / elapsed;
                        let pct = (total_done as f64 / total as f64) * 100.0;
                        let eta = if speed > 1.0 && total > total_done {
                            Some((total - total_done) as f64 / speed)
                        } else {
                            None
                        };
                        progress_cb(ProgressUpdate {
                            status: "downloading",
                            progress: pct.min(99.5),
                            speed,
                            eta,
                            file_size: Some(total),
                            title: Some(title_clone.clone()),
                        });
                    }
                }
                file.flush().await.ok();
                Ok::<(), DownloadError>(())
            }));
        }

        for handle in handles {
            match handle.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    if !err.cancelled {
                        let _ = tokio::fs::remove_file(&partial_path).await;
                    }
                    return Err(err);
                }
                Err(err) => return Err(DownloadError::permanent("INTERNAL_ERROR", err.to_string())),
            }
        }
    } else {
        // Single-stream download with automatic byte-accurate Range resume if .vgpart exists.
        let mut resume_from = if accepts_ranges && existing_partial_len > 0 && total_size.is_none_or(|t| existing_partial_len < t) {
            existing_partial_len
        } else {
            0
        };
        let mut req = client.get(url);
        if let Some(ctx) = auth {
            req = req.headers(ctx.build_headers_for_url(url));
        }
        if resume_from > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={resume_from}-"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(DownloadError::auth_required(format!("HTTP {status} downloading media")));
        }
        if status >= 400 {
            return Err(DownloadError::permanent("HTTP_ERROR", format!("HTTP {status} downloading media")));
        }
        if status == 200 {
            resume_from = 0;
            if let Some(len) = resp.content_length() {
                total_size = Some(len);
            }
        } else if status == 206 && total_size.is_none() {
            if let Some(len) = resp.content_length() {
                total_size = Some(resume_from + len);
            }
        }

        let mut file = if resume_from > 0 {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&partial_path)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?
        } else {
            OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&partial_path)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?
        };

        let mut done = resume_from;
        let mut session_bytes = 0u64;
        let mut stream = resp.bytes_stream();
        let mut last_emit = Instant::now();

        while let Some(chunk_res) = stream.next().await {
            if cancelled.load(Ordering::Acquire) {
                file.flush().await.ok();
                return Err(DownloadError::cancelled());
            }
            let chunk = chunk_res.map_err(|e| DownloadError::permanent("NETWORK_ERROR", e.to_string()))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
            let n = chunk.len() as u64;
            done += n;
            session_bytes += n;

            if speed_limit > 0 {
                let expected = session_bytes as f64 / speed_limit as f64;
                let actual = start_time.elapsed().as_secs_f64();
                if expected > actual {
                    tokio::time::sleep(Duration::from_secs_f64((expected - actual).min(0.5))).await;
                }
            }

            if last_emit.elapsed() >= Duration::from_millis(200) {
                last_emit = Instant::now();
                let elapsed = start_time.elapsed().as_secs_f64().max(0.05);
                let speed = session_bytes as f64 / elapsed;
                let pct = total_size
                    .filter(|t| *t > 0)
                    .map(|t| (done as f64 / t as f64) * 100.0)
                    .unwrap_or(0.0);
                let eta = total_size.and_then(|t| {
                    if speed > 1.0 && t > done {
                        Some((t - done) as f64 / speed)
                    } else {
                        None
                    }
                });
                progress_cb(ProgressUpdate {
                    status: "downloading",
                    progress: pct.min(99.5),
                    speed,
                    eta,
                    file_size: total_size.or(Some(done)),
                    title: Some(title.clone()),
                });
            }
        }
        file.flush().await.ok();
    }

    let dest = allocate_output_path(output_dir, &title, &ext, transliterate_bangla);
    if tokio::fs::rename(&partial_path, &dest).await.is_err() {
        tokio::fs::copy(&partial_path, &dest)
            .await
            .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        let _ = tokio::fs::remove_file(&partial_path).await;
    }
    let final_size = tokio::fs::metadata(&dest).await.map(|m| m.len()).ok();
    Ok(DownloadOutcome {
        file_path: dest.to_string_lossy().into_owned(),
        file_size: final_size,
        title,
    })
}

#[derive(Debug)]
struct YtDlpProgressTracker {
    multi_stream: bool,
    pinned_title: Option<String>,
    stream_index: usize,
    completed_bytes: u64,
    last_stream_bytes: u64,
    last_title: String,
}

fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            let _ = chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn parse_opt_u64(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("na") || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    if let Ok(v) = trimmed.parse::<u64>() {
        return Some(v);
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as u64)
}

fn parse_opt_f64(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("na") || trimmed.eq_ignore_ascii_case("none") {
        return None;
    }
    trimmed
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

impl YtDlpProgressTracker {
    fn new(multi_stream: bool, pinned_title: Option<String>) -> Self {
        Self {
            multi_stream,
            pinned_title: pinned_title.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            stream_index: 0,
            completed_bytes: 0,
            last_stream_bytes: 0,
            last_title: String::new(),
        }
    }

    fn effective_title(&self) -> Option<String> {
        if let Some(ref pinned) = self.pinned_title {
            return Some(pinned.clone());
        }
        (!self.last_title.is_empty()).then(|| self.last_title.clone())
    }

    fn map_stream_pct(&self, raw_pct: f64) -> f64 {
        let clamped = raw_pct.clamp(0.0, 100.0);
        if self.multi_stream {
            match self.stream_index {
                0 => clamped * 0.88,
                1 => 88.0 + clamped * 0.10,
                _ => 98.0 + (clamped * 0.01).min(1.0),
            }
        } else {
            clamped.min(99.0)
        }
    }

    /// Parses a single stdout/stderr line from yt-dlp.
    /// Returns `Some(ProgressUpdate)` if the line is a `VGPROG:` or `VGPOST:` telemetry line.
    fn parse_line(&mut self, raw_line: &str) -> Option<ProgressUpdate> {
        let cleaned = strip_ansi_escapes(raw_line);
        let trimmed = cleaned.trim();
        if let Some(rest) = trimmed.strip_prefix("VGPROG:") {
            let parts: Vec<&str> = rest.splitn(8, '|').collect();
            if parts.len() != 8 {
                return None;
            }
            let status = parts[0].trim();
            let downloaded = parse_opt_u64(parts[1]);
            let total = parse_opt_u64(parts[2]).or_else(|| parse_opt_u64(parts[3]));
            let speed = parse_opt_f64(parts[4]).unwrap_or(0.0);
            let eta = parse_opt_f64(parts[5]);
            let pct_from_str = parse_opt_f64(parts[6].trim().trim_end_matches('%'));
            let raw_pct = match (downloaded, total) {
                (Some(done), Some(tot)) if tot > 0 => ((done as f64 / tot as f64) * 100.0).clamp(0.0, 100.0),
                _ => pct_from_str.unwrap_or(0.0).clamp(0.0, 100.0),
            };
            let title = parts[7].trim();
            if !title.is_empty() && !title.eq_ignore_ascii_case("na") {
                self.last_title = title.to_owned();
            }
            let title_opt = self.effective_title();

            if status == "finished" {
                let done_bytes = total.or(downloaded).unwrap_or(self.last_stream_bytes);
                let progress = self.map_stream_pct(100.0);
                self.completed_bytes = self.completed_bytes.saturating_add(done_bytes);
                self.stream_index = self.stream_index.saturating_add(1);
                self.last_stream_bytes = 0;
                return Some(ProgressUpdate {
                    status: "downloading",
                    progress: progress.clamp(0.0, 99.5),
                    speed: 0.0,
                    eta: None,
                    file_size: (self.completed_bytes > 0).then_some(self.completed_bytes),
                    title: title_opt,
                });
            }

            if let Some(d) = downloaded {
                self.last_stream_bytes = d;
            }
            let progress = self.map_stream_pct(raw_pct);
            let reported_total = total
                .map(|t| self.completed_bytes.saturating_add(t))
                .or_else(|| {
                    let known = self.completed_bytes.saturating_add(self.last_stream_bytes);
                    (known > 0).then_some(known)
                });
            return Some(ProgressUpdate {
                status: "downloading",
                progress: progress.clamp(0.0, 99.5),
                speed,
                eta,
                file_size: reported_total,
                title: title_opt,
            });
        }

        if let Some(rest) = trimmed.strip_prefix("VGPOST:") {
            let parts: Vec<&str> = rest.splitn(3, '|').collect();
            if parts.len() != 3 {
                return None;
            }
            let status = parts[0].trim();
            let title = parts[2].trim();
            if !title.is_empty() && !title.eq_ignore_ascii_case("na") {
                self.last_title = title.to_owned();
            }
            if matches!(status, "started" | "processing") {
                return Some(ProgressUpdate {
                    status: "postprocessing",
                    progress: 99.0,
                    speed: 0.0,
                    eta: None,
                    file_size: (self.completed_bytes > 0).then_some(self.completed_bytes),
                    title: self.effective_title(),
                });
            }
        }
        None
    }
}

fn ytdlp_base_download_args() -> &'static [&'static str] {
    &[
        "--newline",
        "--progress",
        "--no-warnings",
        "--color",
        "no_color",
        "--progress-delta",
        "0.2",
        "--progress-template",
        "download:VGPROG:%(progress.status)s|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s|%(progress.eta)s|%(progress._percent_str)s|%(info.title)s",
        "--progress-template",
        "postprocess:VGPOST:%(progress.status)s|%(progress.postprocessor)s|%(info.title)s",
        "--print",
        "after_move:VGFILE:%(filepath)s",
        "--print",
        "after_move:VGTITLE:%(title)s",
    ]
}

fn is_default_filename_template(template: &str) -> bool {
    let trimmed = template.trim();
    trimmed.is_empty() || trimmed == "%(title)s.%(ext)s"
}

/// Optional yt-dlp sidecar execution for YouTube/1800+ extractor sites, forwarding Bearer/custom headers cleanly.
#[allow(clippy::too_many_arguments)]
async fn download_with_ytdlp(
    ytdlp: &Path,
    tools: &MediaTools,
    job_id: &str,
    url: &str,
    format_id: &str,
    preferred_title: Option<&str>,
    audio_only: bool,
    audio_format: &str,
    auth: Option<&AuthContext>,
    settings: &SettingsValues,
    output_dir: &Path,
    temp_dir: &Path,
    cancelled: Arc<AtomicBool>,
    progress_cb: Arc<dyn Fn(ProgressUpdate) + Send + Sync>,
) -> Result<DownloadOutcome, DownloadError> {
    tokio::fs::create_dir_all(output_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    let cookie_file = write_temp_cookie_file(auth, temp_dir).await;
    let use_staged_rename = is_default_filename_template(&settings.filename_template);
    let safe_job_tag: String = job_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    let out_template = if use_staged_rename {
        output_dir.join(format!(".vidgrab-{safe_job_tag}.%(ext)s"))
    } else {
        output_dir.join(&settings.filename_template)
    };

    let mut cmd = tools.build_ytdlp_command(ytdlp);
    cmd.kill_on_drop(true);
    cmd.args(ytdlp_base_download_args())
        .arg("-o")
        .arg(&out_template);

    // Note: never pass `--restrict-filenames` to yt-dlp, because it strips all
    // non-ASCII scripts (turning Bangla titles like "মিশরে প্রথম দিন" into "_.webm").
    // Instead we apply VidGrab's phonetic Bangla transliterator & safe filename
    // sanitizer (`allocate_output_path`) cleanly after download finishes.
    if settings.download_threads > 1 {
        cmd.args(["-N", &settings.download_threads.to_string()]);
    }
    if settings.speed_limit > 0 {
        cmd.args(["--limit-rate", &settings.speed_limit.to_string()]);
    }
    tools.apply_ytdlp_runtime_env(&mut cmd);
    if audio_only {
        cmd.args(["-x", "--audio-format", audio_format, "-f", "bestaudio/best"]);
    } else {
        if !format_id.is_empty() && format_id != "direct" {
            cmd.args(["-f", format_id]);
        }
        if matches!(settings.postprocess_codec.as_str(), "mp4" | "mkv" | "webm") {
            cmd.args(["--merge-output-format", &settings.postprocess_codec]);
            cmd.args(["--remux-video", &settings.postprocess_codec]);
        }
    }
    attach_ytdlp_auth(&mut cmd, auth, cookie_file.as_deref());
    cmd.arg(url);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| DownloadError::permanent("COMPONENT_MISSING", e.to_string()))?;

    let multi_stream = !audio_only && format_id.contains('+');
    let pinned_title = preferred_title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned);
    let tracker = Arc::new(std::sync::Mutex::new(YtDlpProgressTracker::new(
        multi_stream,
        pinned_title,
    )));

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stderr_tracker = Arc::clone(&tracker);
    let stderr_progress_cb = Arc::clone(&progress_cb);
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
            let trimmed = line.trim();
            if trimmed.starts_with("VGPROG:") || trimmed.starts_with("VGPOST:") {
                let maybe_update = stderr_tracker
                    .lock()
                    .ok()
                    .and_then(|mut t| t.parse_line(trimmed));
                if let Some(update) = maybe_update {
                    stderr_progress_cb(update);
                }
            } else {
                buf.push_str(&line);
            }
            line.clear();
        }
        buf
    });

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut final_file: Option<String> = None;
    let mut printed_title: Option<String> = None;

    loop {
        if cancelled.load(Ordering::Acquire) {
            let _ = child.kill().await;
            if let Some(ref cf) = cookie_file {
                let _ = tokio::fs::remove_file(cf).await;
            }
            return Err(DownloadError::cancelled());
        }
        line.clear();
        let read_res = tokio::time::timeout(Duration::from_millis(250), reader.read_line(&mut line)).await;
        match read_res {
            Err(_) => continue, // poll cancel flag every 250ms
            Ok(Ok(0)) => break,
            Ok(Ok(_)) => {
                let trimmed = line.trim();
                if let Some(path) = trimmed.strip_prefix("VGFILE:") {
                    let p = path.trim();
                    if !p.is_empty() {
                        final_file = Some(p.to_owned());
                    }
                } else if let Some(t) = trimmed.strip_prefix("VGTITLE:") {
                    let t = t.trim();
                    if !t.is_empty() && !t.eq_ignore_ascii_case("na") {
                        printed_title = Some(t.to_owned());
                    }
                } else if trimmed.starts_with("VGPROG:") || trimmed.starts_with("VGPOST:") {
                    let maybe_update = tracker
                        .lock()
                        .ok()
                        .and_then(|mut t| t.parse_line(trimmed));
                    if let Some(update) = maybe_update {
                        progress_cb(update);
                    }
                }
            }
            Ok(Err(_)) => break,
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    let stderr_text = stderr_task.await.unwrap_or_default();
    if let Some(ref cf) = cookie_file {
        let _ = tokio::fs::remove_file(cf).await;
    }

    if cancelled.load(Ordering::Acquire) {
        return Err(DownloadError::cancelled());
    }
    if !status.success() {
        if stderr_text.contains("401") || stderr_text.contains("403") || stderr_text.to_ascii_lowercase().contains("sign in") {
            return Err(DownloadError::auth_required(
                "Authentication required (share fresh cookies or Bearer token)",
            ));
        }
        return Err(DownloadError::permanent(
            "HTTP_ERROR",
            stderr_text.lines().last().unwrap_or("yt-dlp download failed"),
        ));
    }

    let last_title = printed_title
        .or_else(|| {
            tracker
                .lock()
                .ok()
                .map(|t| t.last_title.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();
    let display_title = preferred_title
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .or_else(|| (!last_title.is_empty()).then(|| last_title.clone()))
        .unwrap_or_else(|| "Download".to_owned());

    let raw_path = final_file.unwrap_or_default();
    let mut final_path = raw_path.clone();
    if !raw_path.is_empty() {
        let src = PathBuf::from(&raw_path);
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp4");
        let existing_stem = src
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let needs_rename = use_staged_rename
            || settings.transliterate_bangla_filenames
            || existing_stem.is_empty()
            || existing_stem.chars().all(|c| c == '_' || c == '-' || c.is_whitespace());
        if needs_rename && src.exists() {
            let target_dir = src.parent().unwrap_or(output_dir);
            let stem_source = if use_staged_rename
                || existing_stem.is_empty()
                || existing_stem.chars().all(|c| c == '_' || c == '-' || c.is_whitespace())
            {
                display_title.as_str()
            } else {
                existing_stem
            };
            let dest = allocate_output_path(
                target_dir,
                stem_source,
                ext,
                settings.transliterate_bangla_filenames,
            );
            if dest != src {
                if tokio::fs::rename(&src, &dest).await.is_ok() {
                    final_path = dest.to_string_lossy().into_owned();
                } else if tokio::fs::copy(&src, &dest).await.is_ok() {
                    let _ = tokio::fs::remove_file(&src).await;
                    final_path = dest.to_string_lossy().into_owned();
                }
            }
        }
    }

    let size = if !final_path.is_empty() {
        tokio::fs::metadata(&final_path).await.map(|m| m.len()).ok()
    } else {
        None
    };
    Ok(DownloadOutcome {
        file_path: final_path,
        file_size: size,
        title: display_title,
    })
}

/// Unified job execution pipeline: Pure Rust HLS -> Pure Rust Multi-Chunk Direct HTTP -> yt-dlp sidecar.
#[allow(clippy::too_many_arguments)]
pub async fn execute_download(
    client: &Client,
    job_id: &str,
    url: &str,
    format_id: &str,
    title: Option<&str>,
    audio_only: bool,
    audio_format: &str,
    auth: Option<&AuthContext>,
    settings: &SettingsValues,
    tools: &MediaTools,
    temp_dir: &Path,
    cancelled: Arc<AtomicBool>,
    progress_cb: Arc<dyn Fn(ProgressUpdate) + Send + Sync>,
) -> Result<DownloadOutcome, DownloadError> {
    let output_dir = PathBuf::from(&settings.download_dir);

    // 1. Extractor sites (YouTube, Vimeo, TikTok, etc.) use yt-dlp sidecar if installed.
    if is_extractor_site(url) {
        let Some(ref ytdlp) = tools.ytdlp else {
            return Err(DownloadError::permanent(
                "COMPONENT_MISSING",
                "This site requires yt-dlp; install yt-dlp or place it in PATH",
            ));
        };
        return download_with_ytdlp(
            ytdlp,
            tools,
            job_id,
            url,
            format_id,
            title,
            audio_only,
            audio_format,
            auth,
            settings,
            &output_dir,
            temp_dir,
            cancelled,
            progress_cb,
        )
        .await;
    }

    // 2. Native Pure-Rust DASH (.mpd) stream!
    if is_dash_url(url, None) {
        let fallback_title = title
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| infer_title_and_ext(url, None, None).0);
        return download_dash_stream(
            client,
            url,
            if format_id.starts_with("dash-") { Some(format_id) } else { None },
            auth,
            &output_dir,
            temp_dir,
            &fallback_title,
            settings.transliterate_bangla_filenames,
            settings.download_threads.clamp(1, 16) as usize,
            tools.ffmpeg.as_deref(),
            audio_only,
            audio_format,
            cancelled,
            progress_cb,
        )
        .await;
    }

    // 3. Native Pure-Rust HLS (.m3u8) stream!
    if is_hls_url(url, None) {
        let fallback_title = title
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| infer_title_and_ext(url, None, None).0);
        return download_hls_stream(
            client,
            url,
            if format_id.is_empty() { None } else { Some(format_id) },
            auth,
            &output_dir,
            temp_dir,
            &fallback_title,
            settings.transliterate_bangla_filenames,
            settings.download_threads.clamp(1, 16) as usize,
            tools.ffmpeg.as_deref(),
            audio_only,
            audio_format,
            cancelled,
            progress_cb,
        )
        .await;
    }

    // 3. Probe Content-Type to distinguish extensionless HLS, direct media, or generic HTML pages.
    let mut head_req = client.head(url);
    if let Some(ctx) = auth {
        head_req = head_req.headers(ctx.build_headers_for_url(url));
    }
    let content_type = head_req.send().await.ok().and_then(|r| {
        if r.status().as_u16() < 400 {
            r.headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        } else {
            None
        }
    });

    if is_dash_url(url, content_type.as_deref()) {
        let fallback_title = title
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| infer_title_and_ext(url, content_type.as_deref(), None).0);
        return download_dash_stream(
            client,
            url,
            if format_id.starts_with("dash-") { Some(format_id) } else { None },
            auth,
            &output_dir,
            temp_dir,
            &fallback_title,
            settings.transliterate_bangla_filenames,
            settings.download_threads.clamp(1, 16) as usize,
            tools.ffmpeg.as_deref(),
            audio_only,
            audio_format,
            cancelled,
            progress_cb,
        )
        .await;
    }

    if is_hls_url(url, content_type.as_deref()) {
        let fallback_title = title
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| infer_title_and_ext(url, content_type.as_deref(), None).0);
        return download_hls_stream(
            client,
            url,
            if format_id.is_empty() { None } else { Some(format_id) },
            auth,
            &output_dir,
            temp_dir,
            &fallback_title,
            settings.transliterate_bangla_filenames,
            settings.download_threads.clamp(1, 16) as usize,
            tools.ffmpeg.as_deref(),
            audio_only,
            audio_format,
            cancelled,
            progress_cb,
        )
        .await;
    }

    // If it's an HTML webpage and yt-dlp is available, let yt-dlp extract the embedded video.
    if content_type
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("text/html"))
    {
        if let Some(ref ytdlp) = tools.ytdlp {
            return download_with_ytdlp(
                ytdlp,
                tools,
                job_id,
                url,
                format_id,
                title,
                audio_only,
                audio_format,
                auth,
                settings,
                &output_dir,
                temp_dir,
                cancelled,
                progress_cb,
            )
            .await;
        }
    }

    // 4. High-speed Pure-Rust multi-connection direct HTTP download!
    download_direct_http(
        client,
        url,
        auth,
        &output_dir,
        temp_dir,
        job_id,
        title,
        settings.transliterate_bangla_filenames,
        settings.download_threads.clamp(1, 16) as usize,
        settings.speed_limit.max(0) as u64,
        cancelled,
        progress_cb,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_builder_sanitizes_fields_and_enforces_ipc_payload_budget() {
        let video_info = json!({
            "title": "X".repeat(700),
            "duration": -5.0,
            "uploader": "U".repeat(600),
            "formats": [{
                "format_id": "251",
                "ext": "webm_extremely_long_extension_name_over_32_chars",
                "resolution": "audio only",
                "filesize": 12345,
                "filesize_approx": 67890.5,
                "fps": -1.0,
                "tbr": 128.5,
                "vcodec": "none",
                "acodec": "opus",
                "container": "webm_dash"
            }]
        });
        let probe = build_probe_result_from_ytdlp_json(
            "https://www.youtube.com/watch?v=test123",
            &video_info,
            40,
            128,
        );
        assert_eq!(probe["title"].as_str().unwrap().chars().count(), 512);
        assert!(probe["duration"].is_null());
        assert_eq!(probe["uploader"].as_str().unwrap().chars().count(), 512);
        let fmt = &probe["formats"].as_array().unwrap()[0];
        assert_eq!(fmt["ext"].as_str().unwrap().chars().count(), 32);
        assert_eq!(fmt["filesize"], 12345);
        assert_eq!(fmt["filesize_approx"], 67890);
        assert!(fmt["fps"].is_null());
        assert_eq!(fmt["tbr"], 128.5);

        // Large 128-entry playlist with long titles must be trimmed below MAX_PROBE_JSON_BYTES.
        let big_entries: Vec<Value> = (0..128)
            .map(|i| {
                json!({
                    "id": format!("vid-{i}"),
                    "title": format!("Item {i} {}", "A".repeat(450)),
                    "duration": 180.0,
                    "thumbnail": format!("https://i.ytimg.com/vi/vid{i}/maxresdefault.jpg?pad={}", "z".repeat(200)),
                    "url": format!("https://www.youtube.com/watch?v=vid{i}")
                })
            })
            .collect();
        let playlist_info = json!({
            "_type": "playlist",
            "title": "Huge Playlist",
            "entries": big_entries
        });
        let pl_probe = build_probe_result_from_ytdlp_json(
            "https://www.youtube.com/playlist?list=PLbig",
            &playlist_info,
            40,
            128,
        );
        let encoded_len = serde_json::to_vec(&pl_probe).unwrap().len();
        assert!(
            encoded_len <= MAX_PROBE_JSON_BYTES,
            "playlist probe exceeded IPC payload budget: {encoded_len} bytes"
        );
        assert_eq!(pl_probe["is_playlist"], true);
        assert_eq!(pl_probe["entry_count"], 128);
        assert_eq!(pl_probe["entries_truncated"], true);
        assert!(pl_probe["entries"].as_array().unwrap().len() < 128);
    }

    #[test]
    fn ytdlp_download_args_enable_progress_with_print_and_parse_multi_stream() {
        // `--print` implies `--quiet` in yt-dlp, so `--progress` must always be passed alongside it.
        let args = ytdlp_base_download_args();
        assert!(args.contains(&"--progress"), "must pass --progress when --print is used");
        assert!(args.contains(&"--newline"));
        assert!(args.contains(&"--print"));
        assert!(!args.contains(&"--restrict-filenames"), "must never pass --restrict-filenames (destroys Bangla titles)");

        // Multi-stream (bestvideo+bestaudio) advances monotonically: video 0..88%, audio 88..98%, merge 99%.
        let mut tracker = YtDlpProgressTracker::new(true, None);
        let p1 = tracker
            .parse_line("VGPROG:downloading|500000|1000000|NA|250000.0|2| 50.0%|Demo Video")
            .expect("video progress");
        assert_eq!(p1.status, "downloading");
        assert!((p1.progress - 44.0).abs() < 0.1, "expected ~44%, got {}", p1.progress);
        assert_eq!(p1.speed, 250000.0);
        assert_eq!(p1.eta, Some(2.0));
        assert_eq!(p1.file_size, Some(1000000));
        assert_eq!(p1.title.as_deref(), Some("Demo Video"));

        let p2 = tracker
            .parse_line("VGPROG:finished|1000000|1000000|NA|250000.0|NA|100.0%|Demo Video")
            .expect("video finished");
        assert!((p2.progress - 88.0).abs() < 0.1);

        // Second stream (audio) uses total_bytes_estimate when total_bytes is NA and never jumps backwards.
        let p3 = tracker
            .parse_line("VGPROG:downloading|50000|NA|100000|100000.0|0.5|\u{1b}[0;94m 50.0%\u{1b}[0m|Demo Video")
            .expect("audio progress");
        assert!((p3.progress - 93.0).abs() < 0.1, "expected ~93%, got {}", p3.progress);
        assert_eq!(p3.file_size, Some(1100000));

        // Postprocess line on stderr transitions job cleanly into postprocessing at 99%.
        let p4 = tracker
            .parse_line("VGPOST:started|Merger|Demo Video")
            .expect("postprocess");
        assert_eq!(p4.status, "postprocessing");
        assert!((p4.progress - 99.0).abs() < 0.1);

        // User-supplied custom title stays pinned even when yt-dlp emits a generic title like "master".
        let mut pinned_tracker = YtDlpProgressTracker::new(false, Some("EEE 301 - Lecture 02".to_owned()));
        let p5 = pinned_tracker
            .parse_line("VGPROG:downloading|1000|2000|NA|500.0|2| 50.0%|master")
            .expect("pinned progress");
        assert_eq!(p5.title.as_deref(), Some("EEE 301 - Lecture 02"));
        let p6 = pinned_tracker
            .parse_line("VGPOST:started|Merger|master")
            .expect("pinned postprocess");
        assert_eq!(p6.title.as_deref(), Some("EEE 301 - Lecture 02"));
    }
}
