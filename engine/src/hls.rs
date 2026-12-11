//! Native Pure-Rust HLS (.m3u8) parser and high-speed concurrent segment downloader.
//! Supports master/media playlists, Bearer & scoped custom headers, AES-128-CBC decryption,
//! #EXT-X-MAP init segments, cooperative pause/cancel, and optional ffmpeg remuxing.

use crate::auth::AuthContext;
use crate::downloader::{DownloadError, DownloadOutcome, ProgressUpdate};
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use url::Url;

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

#[derive(Clone, Debug)]
pub struct HlsVariant {
    pub format_id: String,
    pub url: String,
    pub bandwidth: u64,
    pub resolution: Option<String>,
    pub codecs: Option<String>,
    pub fps: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct HlsSegment {
    pub index: usize,
    pub sequence: u64,
    pub url: String,
    pub duration: f64,
    pub key_uri: Option<String>,
    pub iv: Option<[u8; 16]>,
}

#[derive(Clone, Debug)]
pub enum ParsedPlaylist {
    Master { variants: Vec<HlsVariant> },
    Media { init_url: Option<String>, segments: Vec<HlsSegment>, total_duration: f64 },
}

fn parse_attr_list(raw: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        let k_start = i;
        while i < bytes.len() && bytes[i] != b'=' && bytes[i] != b',' {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            break;
        }
        let key = raw[k_start..i].trim().to_ascii_uppercase();
        i += 1; // skip '='
        let val = if i < bytes.len() && bytes[i] == b'"' {
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != b'"' {
                i += 1;
            }
            let s = raw[v_start..i].to_owned();
            if i < bytes.len() {
                i += 1;
            }
            s
        } else {
            let v_start = i;
            while i < bytes.len() && bytes[i] != b',' {
                i += 1;
            }
            raw[v_start..i].trim().to_owned()
        };
        attrs.push((key, val));
    }
    attrs
}

fn parse_hex_iv(raw: &str) -> Option<[u8; 16]> {
    let hex = raw.trim().strip_prefix("0x").or_else(|| raw.trim().strip_prefix("0X"))?;
    if hex.len() > 32 || hex.is_empty() {
        return None;
    }
    let padded = format!("{hex:0>32}");
    let mut out = [0u8; 16];
    for (idx, chunk) in padded.as_bytes().chunks_exact(2).enumerate() {
        let pair = std::str::from_utf8(chunk).ok()?;
        out[idx] = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(out)
}

fn resolve_uri(base: &Url, rel: &str) -> Option<String> {
    base.join(rel.trim()).ok().map(|u| u.to_string())
}

pub fn parse_m3u8(base_url: &str, text: &str) -> Result<ParsedPlaylist, DownloadError> {
    let base = Url::parse(base_url)
        .map_err(|e| DownloadError::permanent("BAD_REQUEST", format!("Invalid HLS URL: {e}")))?;

    if text.contains("#EXT-X-STREAM-INF") {
        let mut variants = Vec::new();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let mut i = 0;
        let mut variant_idx = 0usize;
        while i < lines.len() {
            if let Some(rest) = lines[i].strip_prefix("#EXT-X-STREAM-INF:") {
                let attrs = parse_attr_list(rest);
                let mut bandwidth = 0u64;
                let mut resolution = None;
                let mut codecs = None;
                let mut fps = None;
                for (k, v) in attrs {
                    match k.as_str() {
                        "BANDWIDTH" => bandwidth = v.parse().unwrap_or(0),
                        "RESOLUTION" => resolution = Some(v),
                        "CODECS" => codecs = Some(v),
                        "FRAME-RATE" => fps = v.parse().ok(),
                        _ => {}
                    }
                }
                // Next non-comment line is the variant URI.
                let mut j = i + 1;
                while j < lines.len() && (lines[j].is_empty() || lines[j].starts_with('#')) {
                    j += 1;
                }
                if j < lines.len() {
                    if let Some(resolved) = resolve_uri(&base, lines[j]) {
                        let format_id = resolution
                            .as_ref()
                            .map(|r| format!("hls-{r}-{}", variant_idx + 1))
                            .unwrap_or_else(|| format!("hls-{}k-{}", bandwidth / 1000, variant_idx + 1));
                        variants.push(HlsVariant {
                            format_id,
                            url: resolved,
                            bandwidth,
                            resolution,
                            codecs,
                            fps,
                        });
                        variant_idx += 1;
                    }
                    i = j;
                }
            }
            i += 1;
        }
        variants.sort_by(|a, b| b.bandwidth.cmp(&a.bandwidth));
        return Ok(ParsedPlaylist::Master { variants });
    }

    let mut media_sequence: u64 = 0;
    let mut init_url: Option<String> = None;
    let mut cur_key_uri: Option<String> = None;
    let mut cur_iv: Option<[u8; 16]> = None;
    let mut cur_duration = 0.0_f64;
    let mut total_duration = 0.0_f64;
    let mut segments = Vec::new();

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            media_sequence = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            for (k, v) in parse_attr_list(rest) {
                if k == "URI" {
                    init_url = resolve_uri(&base, &v);
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let mut method = String::new();
            let mut uri = None;
            let mut iv = None;
            for (k, v) in parse_attr_list(rest) {
                match k.as_str() {
                    "METHOD" => method = v.to_ascii_uppercase(),
                    "URI" => uri = resolve_uri(&base, &v),
                    "IV" => iv = parse_hex_iv(&v),
                    _ => {}
                }
            }
            if method == "NONE" {
                cur_key_uri = None;
                cur_iv = None;
            } else if method == "AES-128" {
                cur_key_uri = uri;
                cur_iv = iv;
            } else if !method.is_empty() {
                return Err(DownloadError::permanent(
                    "UNSUPPORTED_MEDIA",
                    format!("Unsupported DRM/encryption method in HLS playlist: {method}"),
                ));
            }
        } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let dur_part = rest.split(',').next().unwrap_or("0").trim();
            cur_duration = dur_part.parse().unwrap_or(0.0);
        } else if !line.starts_with('#') {
            if let Some(seg_url) = resolve_uri(&base, line) {
                let idx = segments.len();
                let seq = media_sequence + idx as u64;
                total_duration += cur_duration;
                segments.push(HlsSegment {
                    index: idx,
                    sequence: seq,
                    url: seg_url,
                    duration: cur_duration,
                    key_uri: cur_key_uri.clone(),
                    iv: cur_iv,
                });
                cur_duration = 0.0;
            }
        }
    }

    if segments.is_empty() {
        return Err(DownloadError::permanent(
            "UNSUPPORTED_MEDIA",
            "HLS playlist contained no downloadable segments",
        ));
    }

    Ok(ParsedPlaylist::Media {
        init_url,
        segments,
        total_duration,
    })
}

async fn fetch_bytes(
    client: &Client,
    url: &str,
    auth: Option<&AuthContext>,
    cancelled: &AtomicBool,
    retries: usize,
) -> Result<Vec<u8>, DownloadError> {
    let mut attempt = 0usize;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(DownloadError::cancelled());
        }
        let mut req = client.get(url);
        if let Some(ctx) = auth {
            req = req.headers(ctx.build_headers_for_url(url));
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if status == 401 || status == 403 {
                    return Err(DownloadError::auth_required(format!(
                        "CDN rejected segment request with HTTP {status} (check Bearer token or headers)"
                    )));
                }
                if status == 429 || (500..=599).contains(&status) {
                    if attempt < retries {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(400 * (1 << attempt.min(4)))).await;
                        continue;
                    }
                    return Err(DownloadError::permanent(
                        if status == 429 { "RATE_LIMITED" } else { "HTTP_ERROR" },
                        format!("Upstream CDN returned HTTP {status}"),
                    ));
                }
                if status >= 400 {
                    return Err(DownloadError::permanent("HTTP_ERROR", format!("HTTP {status} fetching stream")));
                }
                match resp.bytes().await {
                    Ok(bytes) => return Ok(bytes.to_vec()),
                    Err(err) if attempt < retries => {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                        let _ = err;
                        continue;
                    }
                    Err(err) => return Err(DownloadError::permanent("NETWORK_ERROR", err.to_string())),
                }
            }
            Err(err) if attempt < retries => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                let _ = err;
            }
            Err(err) => return Err(DownloadError::permanent("NETWORK_ERROR", err.to_string())),
        }
    }
}

fn decrypt_aes128(mut data: Vec<u8>, key: &[u8; 16], iv: &[u8; 16]) -> Result<Vec<u8>, DownloadError> {
    let dec = Aes128CbcDec::new(key.into(), iv.into());
    let plain = dec
        .decrypt_padded_mut::<Pkcs7>(&mut data)
        .map_err(|_| DownloadError::permanent("UNSUPPORTED_MEDIA", "AES-128 HLS segment decryption failed"))?;
    Ok(plain.to_vec())
}

#[allow(clippy::too_many_arguments)]
pub async fn download_hls_stream(
    client: &Client,
    playlist_url: &str,
    selected_format: Option<&str>,
    auth: Option<&AuthContext>,
    output_dir: &Path,
    temp_dir: &Path,
    title: &str,
    transliterate_bangla: bool,
    concurrency: usize,
    ffmpeg_path: Option<&Path>,
    audio_only: bool,
    audio_format: &str,
    cancelled: Arc<AtomicBool>,
    progress_cb: Arc<dyn Fn(ProgressUpdate) + Send + Sync>,
) -> Result<DownloadOutcome, DownloadError> {
    let text_bytes = fetch_bytes(client, playlist_url, auth, &cancelled, 2).await?;
    let text = String::from_utf8_lossy(&text_bytes);
    let parsed = parse_m3u8(playlist_url, &text)?;

    let (media_url, init_url, segments) = match parsed {
        ParsedPlaylist::Master { variants } => {
            let chosen = selected_format
                .and_then(|fid| variants.iter().find(|v| v.format_id == fid))
                .or_else(|| variants.first())
                .ok_or_else(|| DownloadError::permanent("FORMAT_UNAVAILABLE", "No HLS stream variants found"))?;
            let sub_bytes = fetch_bytes(client, &chosen.url, auth, &cancelled, 2).await?;
            let sub_text = String::from_utf8_lossy(&sub_bytes);
            match parse_m3u8(&chosen.url, &sub_text)? {
                ParsedPlaylist::Media { init_url, segments, .. } => (chosen.url.clone(), init_url, segments),
                ParsedPlaylist::Master { .. } => {
                    return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Nested HLS master playlists are unsupported"));
                }
            }
        }
        ParsedPlaylist::Media { init_url, segments, .. } => (playlist_url.to_owned(), init_url, segments),
    };
    let _ = media_url;

    let work_dir = temp_dir.join(format!("hls-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&work_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

    let is_fmp4 = init_url.is_some();
    let total_segments = segments.len();
    let completed_segments = Arc::new(AtomicU64::new(0));
    let downloaded_bytes = Arc::new(AtomicU64::new(0));
    let start_time = Instant::now();

    // Fetch optional fMP4 init segment first.
    let init_bytes = if let Some(ref init) = init_url {
        Some(fetch_bytes(client, init, auth, &cancelled, 2).await?)
    } else {
        None
    };

    // Pre-fetch unique AES-128 keys (usually just 1).
    let mut key_cache: std::collections::HashMap<String, [u8; 16]> = std::collections::HashMap::new();
    for seg in &segments {
        if let Some(ref kuri) = seg.key_uri {
            if !key_cache.contains_key(kuri) {
                let kb = fetch_bytes(client, kuri, auth, &cancelled, 2).await?;
                if kb.len() != 16 {
                    let _ = tokio::fs::remove_dir_all(&work_dir).await;
                    return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Invalid AES-128 key length"));
                }
                let mut arr = [0u8; 16];
                arr.copy_from_slice(&kb);
                key_cache.insert(kuri.clone(), arr);
            }
        }
    }
    let key_cache = Arc::new(key_cache);

    let sem = Arc::new(Semaphore::new(concurrency.clamp(1, 16)));
    let mut handles = Vec::with_capacity(total_segments);

    for seg in segments {
        let permit = sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| DownloadError::permanent("INTERNAL_ERROR", "Semaphore closed"))?;
        let client = client.clone();
        let auth = auth.cloned();
        let cancelled = cancelled.clone();
        let work_dir = work_dir.clone();
        let key_cache = key_cache.clone();
        let completed_segments = completed_segments.clone();
        let downloaded_bytes = downloaded_bytes.clone();
        let progress_cb = progress_cb.clone();

        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let raw = fetch_bytes(&client, &seg.url, auth.as_ref(), &cancelled, 3).await?;
            let data = if let Some(ref kuri) = seg.key_uri {
                let key = key_cache.get(kuri).ok_or_else(|| {
                    DownloadError::permanent("UNSUPPORTED_MEDIA", "Missing HLS decryption key")
                })?;
                let iv = seg.iv.unwrap_or_else(|| {
                    let mut buf = [0u8; 16];
                    buf[8..].copy_from_slice(&seg.sequence.to_be_bytes());
                    buf
                });
                decrypt_aes128(raw, key, &iv)?
            } else {
                raw
            };
            let len = data.len() as u64;
            let seg_path = work_dir.join(format!("seg-{:06}.part", seg.index));
            tokio::fs::write(&seg_path, &data)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

            let done = completed_segments.fetch_add(1, Ordering::AcqRel) + 1;
            let bytes = downloaded_bytes.fetch_add(len, Ordering::AcqRel) + len;
            let elapsed = start_time.elapsed().as_secs_f64().max(0.05);
            let speed = bytes as f64 / elapsed;
            let pct = (done as f64 / total_segments as f64) * 95.0;
            let est_total = (bytes as f64 / (done as f64 / total_segments as f64)) as u64;
            let eta = if speed > 1.0 && est_total > bytes {
                Some((est_total - bytes) as f64 / speed)
            } else {
                None
            };
            progress_cb(ProgressUpdate {
                status: "downloading",
                progress: pct,
                speed,
                eta,
                file_size: Some(est_total),
                title: None,
            });
            Ok::<PathBuf, DownloadError>(seg_path)
        }));
    }

    let mut seg_paths = Vec::with_capacity(total_segments);
    for handle in handles {
        match handle.await {
            Ok(Ok(p)) => seg_paths.push(p),
            Ok(Err(err)) => {
                let _ = tokio::fs::remove_dir_all(&work_dir).await;
                return Err(err);
            }
            Err(err) => {
                let _ = tokio::fs::remove_dir_all(&work_dir).await;
                return Err(DownloadError::permanent("INTERNAL_ERROR", err.to_string()));
            }
        }
    }

    if cancelled.load(Ordering::Acquire) {
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
        return Err(DownloadError::cancelled());
    }

    progress_cb(ProgressUpdate {
        status: "postprocessing",
        progress: 96.0,
        speed: 0.0,
        eta: None,
        file_size: Some(downloaded_bytes.load(Ordering::Acquire)),
        title: None,
    });

    // Concatenate segments sequentially into a single media file.
    let raw_ext = if is_fmp4 { "mp4" } else { "ts" };
    let joined_path = work_dir.join(format!("joined.{raw_ext}"));
    {
        let mut out = File::create(&joined_path)
            .await
            .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        if let Some(ref init) = init_bytes {
            out.write_all(init)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        }
        for path in &seg_paths {
            let chunk = tokio::fs::read(path)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
            out.write_all(&chunk)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        }
        out.flush().await.ok();
    }

    tokio::fs::create_dir_all(output_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

    // Remux to MP4 (or extract audio) if ffmpeg is available.
    let final_path = if let Some(ffmpeg) = ffmpeg_path {
        let target_ext = if audio_only { audio_format } else { "mp4" };
        let dest = crate::sanitizer::allocate_output_path(output_dir, title, target_ext, transliterate_bangla);
        let mut cmd = tokio::process::Command::new(ffmpeg);
        cmd.arg("-y").arg("-v").arg("error").arg("-i").arg(&joined_path);
        if audio_only {
            cmd.arg("-vn");
            match audio_format {
                "mp3" => { cmd.args(["-c:a", "libmp3lame", "-q:a", "0"]); }
                "m4a" => { cmd.args(["-c:a", "aac", "-b:a", "192k"]); }
                "opus" => { cmd.args(["-c:a", "libopus", "-b:a", "128k"]); }
                "flac" => { cmd.args(["-c:a", "flac"]); }
                "wav" => { cmd.args(["-c:a", "pcm_s16le"]); }
                _ => { cmd.args(["-c:a", "copy"]); }
            }
        } else {
            cmd.args(["-c", "copy", "-movflags", "+faststart"]);
        }
        cmd.arg(&dest);
        let status = cmd.status().await;
        if status.is_ok_and(|s| s.success()) && dest.is_file() {
            dest
        } else {
            let fallback = crate::sanitizer::allocate_output_path(output_dir, title, raw_ext, transliterate_bangla);
            tokio::fs::copy(&joined_path, &fallback)
                .await
                .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
            fallback
        }
    } else {
        let dest = crate::sanitizer::allocate_output_path(output_dir, title, raw_ext, transliterate_bangla);
        tokio::fs::copy(&joined_path, &dest)
            .await
            .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        dest
    };

    let final_size = tokio::fs::metadata(&final_path).await.map(|m| m.len()).ok();
    let _ = tokio::fs::remove_dir_all(&work_dir).await;

    Ok(DownloadOutcome {
        file_path: final_path.to_string_lossy().into_owned(),
        file_size: final_size,
        title: title.to_owned(),
    })
}
