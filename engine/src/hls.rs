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
    pub inherited_query: bool,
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
    pub inherited_query: bool,
    pub duration: f64,
    pub key_uri: Option<String>,
    pub key_inherited_query: bool,
    pub iv: Option<[u8; 16]>,
}

#[derive(Clone, Debug)]
pub enum ParsedPlaylist {
    Master {
        variants: Vec<HlsVariant>,
    },
    Media {
        init_url: Option<String>,
        init_inherited_query: bool,
        segments: Vec<HlsSegment>,
        total_duration: f64,
    },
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

/// Propagate query parameters (e.g. Bunny CDN / CloudFront / Akamai directory-scoped tokens)
/// from `base` onto `target` when `target` is on the exact same origin and has no query string
/// of its own. Cross-origin URLs never inherit query parameters, and child URLs with their own
/// query string are left untouched so per-segment presigned URLs are not invalidated.
pub(crate) fn inherit_same_origin_query(base: &Url, target: &mut Url) -> bool {
    if target.query().is_some() {
        return false;
    }
    let Some(query) = base.query().filter(|q| !q.is_empty()) else {
        return false;
    };
    if !base.origin().is_tuple() || target.origin() != base.origin() {
        return false;
    }
    target.set_query(Some(query));
    true
}

pub(crate) fn strip_url_query(raw: &str) -> Option<String> {
    let mut parsed = Url::parse(raw).ok()?;
    if parsed.query().is_none() {
        return None;
    }
    parsed.set_query(None);
    Some(parsed.to_string())
}

fn resolve_uri(base: &Url, rel: &str) -> Option<(String, bool)> {
    let mut joined = base.join(rel.trim()).ok()?;
    let inherited = inherit_same_origin_query(base, &mut joined);
    Some((joined.to_string(), inherited))
}

pub(crate) fn parse_resolution_dims(resolution: Option<&str>) -> (u32, u32) {
    let Some(raw) = resolution else {
        return (0, 0);
    };
    let trimmed = raw.trim();
    if let Some((w_str, h_str)) = trimmed.split_once('x').or_else(|| trimmed.split_once('X')) {
        if let (Ok(w), Ok(h)) = (w_str.trim().parse::<u32>(), h_str.trim().parse::<u32>()) {
            return (h, w);
        }
    }
    if let Some(p) = trimmed.strip_suffix('p').or_else(|| trimmed.strip_suffix('P')) {
        if let Ok(h) = p.trim().parse::<u32>() {
            return (h, 0);
        }
    }
    (0, 0)
}

fn parse_quality_token_in_segment(seg: &str) -> Option<String> {
    let lower = seg.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    // Match explicit height tags like "360p", "720p", "video_480p", "hls-1080p".
    for standard in ["2160p", "1440p", "1080p", "720p", "540p", "480p", "360p", "240p", "144p"] {
        let mut search_from = 0;
        while let Some(pos) = lower[search_from..].find(standard) {
            let start = search_from + pos;
            let end = start + standard.len();
            let left_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return Some(standard.to_owned());
            }
            search_from = start + 1;
        }
    }

    // Match explicit WxH tokens like "1280x720" or "640x360".
    let parts: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    for part in parts {
        if let Some((w_str, h_str)) = part.split_once('x') {
            if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                if (160..=7680).contains(&w) && (90..=4320).contains(&h) {
                    return Some(format!("{h}p"));
                }
            }
        }
    }
    None
}

/// Infer a quality hint such as `"360p"` or `"720p"` from an HLS media playlist URL path
/// (e.g. `.../360p/video.m3u8` or `.../video_720p.m3u8`).
pub fn infer_hls_quality_hint(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let segs: Vec<&str> = parsed.path_segments()?.filter(|s| !s.is_empty()).collect();
    for seg in segs.iter().rev().take(3) {
        let stem = seg.strip_suffix(".m3u8").or_else(|| seg.strip_suffix(".m3u")).unwrap_or(seg);
        if let Some(hint) = parse_quality_token_in_segment(stem) {
            return Some(hint);
        }
    }
    None
}

fn is_variant_subdir_segment(seg: &str) -> bool {
    if parse_quality_token_in_segment(seg).is_some() {
        return true;
    }
    let lower = seg.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "low" | "med" | "medium" | "high" | "sd" | "hd" | "fhd" | "uhd" | "video"
    ) || (lower.starts_with('v') && lower.len() <= 3 && lower[1..].bytes().all(|b| b.is_ascii_digit()))
        || (lower.starts_with("level") && lower.len() <= 8)
        || (lower.starts_with("stream") && lower.len() <= 9)
}

fn parent_master_candidates(media_url: &Url) -> Vec<(String, bool)> {
    let Some(raw_segs) = media_url.path_segments() else {
        return Vec::new();
    };
    let segs: Vec<&str> = raw_segs.filter(|s| !s.is_empty()).collect();
    if segs.is_empty() {
        return Vec::new();
    }
    let last_seg = segs[segs.len() - 1];
    let last_stem = last_seg
        .strip_suffix(".m3u8")
        .or_else(|| last_seg.strip_suffix(".m3u"))
        .unwrap_or(last_seg);
    let mut out = Vec::new();
    // Subdirectory variant layout: e.g. `/<id>/360p/video.m3u8` -> `../master.m3u8`, `../playlist.m3u8`.
    if segs.len() >= 2 && is_variant_subdir_segment(segs[segs.len() - 2]) {
        for name in ["../master.m3u8", "../playlist.m3u8"] {
            if let Some((resolved, inherited)) = resolve_uri(media_url, name) {
                if !out.iter().any(|(u, _)| u == &resolved) {
                    out.push((resolved, inherited));
                }
            }
        }
    }
    // Same-directory variant layout: e.g. `/<id>/360p.m3u8` or `/<id>/video_360p.m3u8` -> `./master.m3u8`.
    if parse_quality_token_in_segment(last_stem).is_some() {
        for name in ["master.m3u8", "playlist.m3u8"] {
            if !last_seg.eq_ignore_ascii_case(name) {
                if let Some((resolved, inherited)) = resolve_uri(media_url, name) {
                    if !out.iter().any(|(u, _)| u == &resolved) {
                        out.push((resolved, inherited));
                    }
                }
            }
        }
    }
    out
}

fn same_origin_and_path(left: &Url, right: &Url) -> bool {
    left.origin().is_tuple() && left.origin() == right.origin() && left.path() == right.path()
}

/// Safely check if a quality-subdirectory HLS media playlist (e.g. `.../360p/video.m3u8?...`)
/// belongs to a same-origin parent `master.m3u8` / `playlist.m3u8` that explicitly references
/// this exact variant path. Returns `None` if inaccessible, non-master, or unverified.
pub async fn try_discover_parent_master(
    client: &Client,
    media_url: &str,
    auth: Option<&AuthContext>,
    cancelled: &AtomicBool,
) -> Option<Vec<HlsVariant>> {
    let parsed_media = Url::parse(media_url).ok()?;
    let candidates = parent_master_candidates(&parsed_media);
    if candidates.is_empty() {
        return None;
    }
    let drop_query = AtomicBool::new(false);
    for (candidate_url, inherited) in candidates {
        if cancelled.load(Ordering::Acquire) {
            return None;
        }
        let Ok((bytes, effective_master_url)) = fetch_with_query_fallback(
            client,
            &candidate_url,
            inherited,
            &drop_query,
            auth,
            cancelled,
            0,
        )
        .await
        else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let Ok(ParsedPlaylist::Master { variants }) = parse_m3u8(&effective_master_url, &text) else {
            continue;
        };
        if variants.len() <= 1 {
            continue;
        }
        let verified_parent = variants.iter().any(|v| {
            Url::parse(&v.url)
                .ok()
                .is_some_and(|vu| same_origin_and_path(&vu, &parsed_media))
        });
        if verified_parent {
            return Some(variants);
        }
    }
    None
}

fn parse_height_cap(selector: &str) -> Option<u32> {
    let lower = selector.to_ascii_lowercase();
    let idx = lower.find("height<=")?;
    let rest = lower[idx + "height<=".len()..].trim_start_matches('?');
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().ok().filter(|h| *h > 0)
}

pub(crate) fn select_hls_variant<'a>(
    variants: &'a [HlsVariant],
    selected_format: Option<&str>,
) -> Option<&'a HlsVariant> {
    if variants.is_empty() {
        return None;
    }
    let Some(raw) = selected_format.map(str::trim).filter(|s| !s.is_empty()) else {
        return variants.first();
    };
    let normalized = raw.split('+').next().unwrap_or(raw).trim();
    if let Some(exact) = variants
        .iter()
        .find(|v| v.format_id == raw || v.format_id == normalized)
    {
        return Some(exact);
    }
    if let Some(cap) = parse_height_cap(raw) {
        if let Some(within_cap) = variants.iter().find(|v| {
            let (h, _) = parse_resolution_dims(v.resolution.as_deref());
            h > 0 && h <= cap
        }) {
            return Some(within_cap);
        }
        // All variants exceed cap: choose the lowest resolution variant available.
        return variants.last();
    }
    variants.first()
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
                let mut avg_bandwidth = 0u64;
                let mut resolution = None;
                let mut codecs = None;
                let mut fps = None;
                for (k, v) in attrs {
                    match k.as_str() {
                        "BANDWIDTH" => bandwidth = v.parse().unwrap_or(0),
                        "AVERAGE-BANDWIDTH" => avg_bandwidth = v.parse().unwrap_or(0),
                        "RESOLUTION" => resolution = Some(v),
                        "CODECS" => codecs = Some(v),
                        "FRAME-RATE" => fps = v.parse().ok(),
                        _ => {}
                    }
                }
                if bandwidth == 0 && avg_bandwidth > 0 {
                    bandwidth = avg_bandwidth;
                }
                // Next non-comment line is the variant URI.
                let mut j = i + 1;
                while j < lines.len() && (lines[j].is_empty() || lines[j].starts_with('#')) {
                    j += 1;
                }
                if j < lines.len() {
                    if let Some((resolved, inherited_query)) = resolve_uri(&base, lines[j]) {
                        let format_id = resolution
                            .as_ref()
                            .map(|r| format!("hls-{r}-{}", variant_idx + 1))
                            .unwrap_or_else(|| format!("hls-{}k-{}", bandwidth / 1000, variant_idx + 1));
                        variants.push(HlsVariant {
                            format_id,
                            url: resolved,
                            inherited_query,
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
        variants.sort_by(|a, b| {
            let (ah, aw) = parse_resolution_dims(a.resolution.as_deref());
            let (bh, bw) = parse_resolution_dims(b.resolution.as_deref());
            bh.cmp(&ah)
                .then_with(|| bw.cmp(&aw))
                .then_with(|| b.bandwidth.cmp(&a.bandwidth))
        });
        return Ok(ParsedPlaylist::Master { variants });
    }

    let mut media_sequence: u64 = 0;
    let mut init_url: Option<String> = None;
    let mut init_inherited_query = false;
    let mut cur_key_uri: Option<String> = None;
    let mut cur_key_inherited_query = false;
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
                    if let Some((u, inherited)) = resolve_uri(&base, &v) {
                        init_url = Some(u);
                        init_inherited_query = inherited;
                    }
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            let mut method = String::new();
            let mut uri: Option<(String, bool)> = None;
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
                cur_key_inherited_query = false;
                cur_iv = None;
            } else if method == "AES-128" {
                match uri {
                    Some((u, inherited)) => {
                        cur_key_uri = Some(u);
                        cur_key_inherited_query = inherited;
                    }
                    None => {
                        cur_key_uri = None;
                        cur_key_inherited_query = false;
                    }
                }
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
            if let Some((seg_url, inherited_query)) = resolve_uri(&base, line) {
                let idx = segments.len();
                let seq = media_sequence + idx as u64;
                total_duration += cur_duration;
                segments.push(HlsSegment {
                    index: idx,
                    sequence: seq,
                    url: seg_url,
                    inherited_query,
                    duration: cur_duration,
                    key_uri: cur_key_uri.clone(),
                    key_inherited_query: cur_key_inherited_query,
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
        init_inherited_query,
        segments,
        total_duration,
    })
}

async fn fetch_bytes_with_url(
    client: &Client,
    url: &str,
    auth: Option<&AuthContext>,
    cancelled: &AtomicBool,
    retries: usize,
) -> Result<(Vec<u8>, String), DownloadError> {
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
                let final_url = resp.url().to_string();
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
                    Ok(bytes) => return Ok((bytes.to_vec(), final_url)),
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

async fn fetch_with_query_fallback(
    client: &Client,
    url: &str,
    inherited_query: bool,
    drop_inherited_query: &AtomicBool,
    auth: Option<&AuthContext>,
    cancelled: &AtomicBool,
    retries: usize,
) -> Result<(Vec<u8>, String), DownloadError> {
    if inherited_query && drop_inherited_query.load(Ordering::Acquire) {
        if let Some(bare) = strip_url_query(url) {
            return fetch_bytes_with_url(client, &bare, auth, cancelled, retries).await;
        }
    }
    match fetch_bytes_with_url(client, url, auth, cancelled, retries).await {
        Ok(res) => Ok(res),
        Err(err)
            if inherited_query
                && (err.code == "AUTH_REQUIRED"
                    || (err.code == "HTTP_ERROR" && err.message.contains("HTTP 400"))) =>
        {
            if let Some(bare) = strip_url_query(url) {
                if let Ok(res) = fetch_bytes_with_url(client, &bare, auth, cancelled, 0).await {
                    drop_inherited_query.store(true, Ordering::Release);
                    return Ok(res);
                }
            }
            Err(err)
        }
        Err(err) => Err(err),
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
    let (text_bytes, effective_playlist_url) =
        fetch_bytes_with_url(client, playlist_url, auth, &cancelled, 2).await?;
    let text = String::from_utf8_lossy(&text_bytes);
    let parsed = parse_m3u8(&effective_playlist_url, &text)?;

    let drop_inherited_query = Arc::new(AtomicBool::new(false));
    let (media_url, init_url, init_inherited_query, segments) = match parsed {
        ParsedPlaylist::Master { variants } => {
            let chosen = select_hls_variant(&variants, selected_format)
                .ok_or_else(|| DownloadError::permanent("FORMAT_UNAVAILABLE", "No HLS stream variants found"))?;
            let (sub_bytes, effective_sub_url) = fetch_with_query_fallback(
                client,
                &chosen.url,
                chosen.inherited_query,
                &drop_inherited_query,
                auth,
                &cancelled,
                2,
            )
            .await?;
            let sub_text = String::from_utf8_lossy(&sub_bytes);
            match parse_m3u8(&effective_sub_url, &sub_text)? {
                ParsedPlaylist::Media {
                    init_url,
                    init_inherited_query,
                    segments,
                    ..
                } => (effective_sub_url, init_url, init_inherited_query, segments),
                ParsedPlaylist::Master { .. } => {
                    return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Nested HLS master playlists are unsupported"));
                }
            }
        }
        ParsedPlaylist::Media {
            init_url,
            init_inherited_query,
            segments,
            ..
        } => {
            let mut upgraded = None;
            if selected_format != Some("hls-native") {
                if let Some(variants) =
                    try_discover_parent_master(client, &effective_playlist_url, auth, &cancelled).await
                {
                    if let Some(chosen) = select_hls_variant(&variants, selected_format) {
                        let same_variant = Url::parse(&chosen.url)
                            .ok()
                            .zip(Url::parse(&effective_playlist_url).ok())
                            .is_some_and(|(a, b)| same_origin_and_path(&a, &b));
                        if !same_variant {
                            if let Ok((sub_bytes, effective_sub_url)) = fetch_with_query_fallback(
                                client,
                                &chosen.url,
                                chosen.inherited_query,
                                &drop_inherited_query,
                                auth,
                                &cancelled,
                                1,
                            )
                            .await
                            {
                                let sub_text = String::from_utf8_lossy(&sub_bytes);
                                if let Ok(ParsedPlaylist::Media {
                                    init_url: up_init,
                                    init_inherited_query: up_init_q,
                                    segments: up_segs,
                                    ..
                                }) = parse_m3u8(&effective_sub_url, &sub_text)
                                {
                                    upgraded = Some((effective_sub_url, up_init, up_init_q, up_segs));
                                }
                            }
                        }
                    }
                }
            }
            upgraded.unwrap_or((effective_playlist_url, init_url, init_inherited_query, segments))
        }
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
        match fetch_with_query_fallback(
            client,
            init,
            init_inherited_query,
            &drop_inherited_query,
            auth,
            &cancelled,
            2,
        )
        .await
        {
            Ok((bytes, _)) => Some(bytes),
            Err(err) => {
                let _ = tokio::fs::remove_dir_all(&work_dir).await;
                return Err(err);
            }
        }
    } else {
        None
    };

    // Pre-fetch unique AES-128 keys (usually just 1).
    let mut key_cache: std::collections::HashMap<String, [u8; 16]> = std::collections::HashMap::new();
    for seg in &segments {
        if let Some(ref kuri) = seg.key_uri {
            if !key_cache.contains_key(kuri) {
                let kb = match fetch_with_query_fallback(
                    client,
                    kuri,
                    seg.key_inherited_query,
                    &drop_inherited_query,
                    auth,
                    &cancelled,
                    2,
                )
                .await
                {
                    Ok((bytes, _)) => bytes,
                    Err(err) => {
                        let _ = tokio::fs::remove_dir_all(&work_dir).await;
                        return Err(err);
                    }
                };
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
    let failed = Arc::new(AtomicBool::new(false));
    let mut handles = Vec::with_capacity(total_segments);

    for seg in segments {
        if cancelled.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
            break;
        }
        let permit = sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| DownloadError::permanent("INTERNAL_ERROR", "Semaphore closed"))?;
        if cancelled.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
            drop(permit);
            break;
        }
        let client = client.clone();
        let auth = auth.cloned();
        let cancelled = cancelled.clone();
        let failed = failed.clone();
        let drop_inherited_query = drop_inherited_query.clone();
        let work_dir = work_dir.clone();
        let key_cache = key_cache.clone();
        let completed_segments = completed_segments.clone();
        let downloaded_bytes = downloaded_bytes.clone();
        let progress_cb = progress_cb.clone();

        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let res: Result<PathBuf, DownloadError> = async {
                let (raw, _) = fetch_with_query_fallback(
                    &client,
                    &seg.url,
                    seg.inherited_query,
                    &drop_inherited_query,
                    auth.as_ref(),
                    &cancelled,
                    3,
                )
                .await?;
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
                Ok(seg_path)
            }
            .await;
            if res.is_err() {
                failed.store(true, Ordering::Release);
            }
            res
        }));
    }

    let mut seg_paths = Vec::with_capacity(total_segments);
    let mut first_error: Option<DownloadError> = None;
    for handle in handles {
        match handle.await {
            Ok(Ok(p)) => seg_paths.push(p),
            Ok(Err(err)) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some(DownloadError::permanent("INTERNAL_ERROR", err.to_string()));
                }
            }
        }
    }
    if let Some(err) = first_error {
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
        return Err(err);
    }

    if cancelled.load(Ordering::Acquire) || seg_paths.len() != total_segments {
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
            let _ = tokio::fs::remove_file(path).await;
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
        crate::components::apply_process_tool_env(&mut cmd);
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn master_playlist_inherits_same_origin_query_token_safely() {
        let base = "https://frb26-r2.b-cdn.net/recordings/live-classes/abc/master.m3u8?token=HS256-tok&token_ignore_params=true&token_path=%2Frecordings%2Flive-classes%2Fabc%2F&expires=1797372474&sig=HS256-tok";
        let m3u8 = "\
#EXTM3U
#EXT-X-VERSION:3
#EXT-X-STREAM-INF:BANDWIDTH=4739462,RESOLUTION=1280x720
720p/video.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2443787,RESOLUTION=854x480
480p/video.m3u8?own=1
#EXT-X-STREAM-INF:BANDWIDTH=1415528,RESOLUTION=640x360
https://other-cdn.example.net/360p/video.m3u8
";
        let ParsedPlaylist::Master { variants } = parse_m3u8(base, m3u8).unwrap() else {
            panic!("expected master playlist");
        };
        assert_eq!(variants.len(), 3);
        assert_eq!(
            variants[0].url,
            "https://frb26-r2.b-cdn.net/recordings/live-classes/abc/720p/video.m3u8?token=HS256-tok&token_ignore_params=true&token_path=%2Frecordings%2Flive-classes%2Fabc%2F&expires=1797372474&sig=HS256-tok"
        );
        assert!(variants[0].inherited_query);

        assert_eq!(
            variants[1].url,
            "https://frb26-r2.b-cdn.net/recordings/live-classes/abc/480p/video.m3u8?own=1"
        );
        assert!(!variants[1].inherited_query);

        assert_eq!(variants[2].url, "https://other-cdn.example.net/360p/video.m3u8");
        assert!(!variants[2].inherited_query);
    }

    #[test]
    fn media_playlist_inherits_query_for_map_key_and_segments_without_leaking_cross_origin() {
        let base = "https://cdn.example.com/vod/720p/video.m3u8?token=dir-tok&expires=9999999999";
        let m3u8 = "\
#EXTM3U
#EXT-X-VERSION:7
#EXT-X-MAP:URI=\"init.mp4\"
#EXT-X-KEY:METHOD=AES-128,URI=\"enc.key\"
#EXTINF:4.0,
video0.ts
#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.other.example/enc.key\"
#EXTINF:4.0,
video1.ts?X-Amz-Signature=per-segment
#EXTINF:4.0,
https://other-cdn.example.net/video2.ts
";
        let ParsedPlaylist::Media {
            init_url,
            init_inherited_query,
            segments,
            ..
        } = parse_m3u8(base, m3u8).unwrap()
        else {
            panic!("expected media playlist");
        };
        assert_eq!(
            init_url.as_deref(),
            Some("https://cdn.example.com/vod/720p/init.mp4?token=dir-tok&expires=9999999999")
        );
        assert!(init_inherited_query);
        assert_eq!(segments.len(), 3);

        assert_eq!(
            segments[0].url,
            "https://cdn.example.com/vod/720p/video0.ts?token=dir-tok&expires=9999999999"
        );
        assert!(segments[0].inherited_query);
        assert_eq!(
            segments[0].key_uri.as_deref(),
            Some("https://cdn.example.com/vod/720p/enc.key?token=dir-tok&expires=9999999999")
        );
        assert!(segments[0].key_inherited_query);

        assert_eq!(
            segments[1].url,
            "https://cdn.example.com/vod/720p/video1.ts?X-Amz-Signature=per-segment"
        );
        assert!(!segments[1].inherited_query);
        assert_eq!(segments[1].key_uri.as_deref(), Some("https://keys.other.example/enc.key"));
        assert!(!segments[1].key_inherited_query);

        assert_eq!(segments[2].url, "https://other-cdn.example.net/video2.ts");
        assert!(!segments[2].inherited_query);
    }

    async fn spawn_mock_hls_server(
        handler: impl Fn(&str) -> (&'static str, &'static str, Vec<u8>) + Send + Sync + 'static,
    ) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let target = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (status, content_type, body) = handler(target);
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                });
            }
        });
        (port, task)
    }

    #[tokio::test]
    async fn downloads_bunny_style_token_authenticated_hls_stream() {
        let expected_qs = "token=HS256-valid&token_ignore_params=true&expires=1999999999&sig=HS256-valid";
        let (port, server) = spawn_mock_hls_server(move |target| {
            let (path, qs) = target.split_once('?').unwrap_or((target, ""));
            if qs != expected_qs {
                return ("403 Forbidden", "text/plain", b"denied".to_vec());
            }
            match path {
                "/live/master.m3u8" => (
                    "200 OK",
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1280x720\n720p/video.m3u8\n".to_vec(),
                ),
                "/live/720p/video.m3u8" => (
                    "200 OK",
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\n#EXTINF:4.0,\nvideo0.ts\n#EXTINF:4.0,\nvideo1.ts\n#EXT-X-ENDLIST\n".to_vec(),
                ),
                "/live/720p/video0.ts" => ("200 OK", "video/mp2t", b"SEG0-DATA-".to_vec()),
                "/live/720p/video1.ts" => ("200 OK", "video/mp2t", b"SEG1-DATA".to_vec()),
                _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
            }
        })
        .await;

        let dir = std::env::temp_dir().join(format!("vg-hls-token-{}", uuid::Uuid::new_v4()));
        let out_dir = dir.join("out");
        let tmp_dir = dir.join("tmp");
        let client = Client::new();
        let url = format!("http://127.0.0.1:{port}/live/master.m3u8?{expected_qs}");

        let outcome = download_hls_stream(
            &client,
            &url,
            None,
            None,
            &out_dir,
            &tmp_dir,
            "Chapter 01 Lecture 01",
            false,
            4,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .expect("token-signed HLS download should succeed");

        let bytes = std::fs::read(&outcome.file_path).unwrap();
        assert_eq!(bytes, b"SEG0-DATA-SEG1-DATA");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn falls_back_to_bare_segment_urls_when_single_object_manifest_signature_is_rejected() {
        let (port, server) = spawn_mock_hls_server(|target| match target {
            "/vod/media.m3u8?X-Amz-Signature=playlist-only" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                b"#EXTM3U\n#EXTINF:4.0,\nseg0.ts\n#EXTINF:4.0,\nseg1.ts\n#EXT-X-ENDLIST\n".to_vec(),
            ),
            "/vod/seg0.ts" => ("200 OK", "video/mp2t", b"PUBLIC0-".to_vec()),
            "/vod/seg1.ts" => ("200 OK", "video/mp2t", b"PUBLIC1".to_vec()),
            // Simulate S3 rejecting the playlist's single-object signature on segment paths.
            "/vod/seg0.ts?X-Amz-Signature=playlist-only"
            | "/vod/seg1.ts?X-Amz-Signature=playlist-only" => {
                ("403 Forbidden", "application/xml", b"SignatureDoesNotMatch".to_vec())
            }
            _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
        })
        .await;

        let dir = std::env::temp_dir().join(format!("vg-hls-s3fallback-{}", uuid::Uuid::new_v4()));
        let out_dir = dir.join("out");
        let tmp_dir = dir.join("tmp");
        let client = Client::new();
        let url = format!("http://127.0.0.1:{port}/vod/media.m3u8?X-Amz-Signature=playlist-only");

        let outcome = download_hls_stream(
            &client,
            &url,
            None,
            None,
            &out_dir,
            &tmp_dir,
            "S3 Fallback Test",
            false,
            2,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .expect("single-object presigned playlist fallback should succeed");

        let bytes = std::fs::read(&outcome.file_path).unwrap();
        assert_eq!(bytes, b"PUBLIC0-PUBLIC1");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn still_returns_auth_required_when_segment_token_is_genuinely_rejected() {
        let (port, server) = spawn_mock_hls_server(|target| match target {
            "/live/media.m3u8?token=expired" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                b"#EXTM3U\n#EXTINF:4.0,\nseg0.ts\n#EXTINF:4.0,\nseg1.ts\n#EXT-X-ENDLIST\n".to_vec(),
            ),
            _ => ("403 Forbidden", "text/plain", b"expired".to_vec()),
        })
        .await;

        let dir = std::env::temp_dir().join(format!("vg-hls-expired-{}", uuid::Uuid::new_v4()));
        let client = Client::new();
        let url = format!("http://127.0.0.1:{port}/live/media.m3u8?token=expired");

        let err = download_hls_stream(
            &client,
            &url,
            None,
            None,
            &dir.join("out"),
            &dir.join("tmp"),
            "Expired Test",
            false,
            2,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "AUTH_REQUIRED");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn master_variants_sort_by_resolution_then_bandwidth_with_avg_bandwidth_and_format_matching() {
        let base = "https://cdn.example.com/m/abc/master.m3u8";
        let m3u8 = "\
#EXTM3U
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1200000,RESOLUTION=640x360,CODECS=\"avc1.4d401e,mp4a.40.2\"
360p/video.m3u8
#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=900000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\"
720p/video.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1800000,RESOLUTION=854x480,CODECS=\"avc1.4d401f,mp4a.40.2\"
480p/video.m3u8
";
        let ParsedPlaylist::Master { variants } = parse_m3u8(base, m3u8).unwrap() else {
            panic!("expected master");
        };
        assert_eq!(variants[0].resolution.as_deref(), Some("1280x720"));
        assert_eq!(variants[0].bandwidth, 900_000);
        assert_eq!(variants[1].resolution.as_deref(), Some("854x480"));
        assert_eq!(variants[2].resolution.as_deref(), Some("640x360"));

        // Default / best picks 720p.
        assert_eq!(select_hls_variant(&variants, None).unwrap().resolution.as_deref(), Some("1280x720"));
        assert_eq!(
            select_hls_variant(&variants, Some("bestvideo+bestaudio/best")).unwrap().resolution.as_deref(),
            Some("1280x720")
        );
        // Explicit format ID matches even if a client mistakenly appends "+bestaudio/best".
        let id_480 = format!("{}+bestaudio/best", variants[1].format_id);
        assert_eq!(select_hls_variant(&variants, Some(&id_480)).unwrap().resolution.as_deref(), Some("854x480"));
        // Height cap selector picks highest variant <= cap.
        assert_eq!(
            select_hls_variant(&variants, Some("bestvideo[height<=?480]+bestaudio/best")).unwrap().resolution.as_deref(),
            Some("854x480")
        );
        assert_eq!(infer_hls_quality_hint("https://frb26.cdn.aparsclassroom.bd/m/abc/360p/video.m3u8?exp=1&sig=2").as_deref(), Some("360p"));
        assert_eq!(infer_hls_quality_hint("https://cdn.example.com/m/abc/video_1280x720.m3u8").as_deref(), Some("720p"));
    }

    #[tokio::test]
    async fn variant_360p_url_discovers_verified_parent_master_and_upgrades_to_720p() {
        let qs = "exp=1999999999&sig=dir-valid";
        let (port, server) = spawn_mock_hls_server(move |target| {
            let (path, q) = target.split_once('?').unwrap_or((target, ""));
            if q != qs {
                return ("403 Forbidden", "text/plain", b"bad sig".to_vec());
            }
            match path {
                "/m/lecture-1/master.m3u8" => (
                    "200 OK",
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=600000,RESOLUTION=640x360\n360p/video.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1280x720\n720p/video.m3u8\n".to_vec(),
                ),
                "/m/lecture-1/360p/video.m3u8" => (
                    "200 OK",
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n".to_vec(),
                ),
                "/m/lecture-1/720p/video.m3u8" => (
                    "200 OK",
                    "application/vnd.apple.mpegurl",
                    b"#EXTM3U\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n".to_vec(),
                ),
                "/m/lecture-1/360p/seg0.ts" => ("200 OK", "video/mp2t", b"LOW-360P-BYTES".to_vec()),
                "/m/lecture-1/720p/seg0.ts" => ("200 OK", "video/mp2t", b"HIGH-720P-BYTES".to_vec()),
                _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
            }
        })
        .await;

        let dir = std::env::temp_dir().join(format!("vg-hls-upgrade-{}", uuid::Uuid::new_v4()));
        let client = Client::new();
        let variant_360 = format!("http://127.0.0.1:{port}/m/lecture-1/360p/video.m3u8?{qs}");

        // 1. Probing the 360p sub-playlist discovers verified parent master variants (720p first).
        let tools = crate::components::MediaTools::default();
        let probe = crate::downloader::probe_media(&client, &variant_360, None, &tools, &dir.join("tmp"), 20, 20)
            .await
            .expect("probe should succeed");
        let formats = probe["formats"].as_array().expect("formats array");
        assert_eq!(formats.len(), 2);
        assert_eq!(formats[0]["resolution"], "1280x720");
        assert_eq!(formats[1]["resolution"], "640x360");

        // 2. Downloading with App default (bestvideo+bestaudio/best) upgrades to 720p!
        let outcome = download_hls_stream(
            &client,
            &variant_360,
            Some("bestvideo+bestaudio/best"),
            None,
            &dir.join("out"),
            &dir.join("tmp"),
            "Physics Lecture 01",
            false,
            2,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .expect("upgraded HLS download should succeed");
        assert_eq!(std::fs::read(&outcome.file_path).unwrap(), b"HIGH-720P-BYTES");

        // 3. Explicitly choosing the 360p format ID from the probed master still downloads 360p!
        let fid_360 = formats[1]["format_id"].as_str().unwrap();
        let outcome_360 = download_hls_stream(
            &client,
            &variant_360,
            Some(fid_360),
            None,
            &dir.join("out"),
            &dir.join("tmp"),
            "Physics Lecture 01 Low",
            false,
            2,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .expect("explicit 360p download should succeed");
        assert_eq!(std::fs::read(&outcome_360.file_path).unwrap(), b"LOW-360P-BYTES");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn variant_360p_falls_back_cleanly_with_clear_label_when_parent_master_is_forbidden() {
        let (port, server) = spawn_mock_hls_server(|target| match target {
            "/m/lecture-2/360p/video.m3u8?sig=file-only" => (
                "200 OK",
                "application/vnd.apple.mpegurl",
                b"#EXTM3U\n#EXTINF:4.0,\nseg0.ts\n#EXT-X-ENDLIST\n".to_vec(),
            ),
            "/m/lecture-2/360p/seg0.ts?sig=file-only" => ("200 OK", "video/mp2t", b"ONLY-360P-BYTES".to_vec()),
            // Parent master rejects the 360p file-scoped signature with 403.
            _ => ("403 Forbidden", "text/plain", b"forbidden".to_vec()),
        })
        .await;

        let dir = std::env::temp_dir().join(format!("vg-hls-fallback-360-{}", uuid::Uuid::new_v4()));
        let client = Client::new();
        let variant_360 = format!("http://127.0.0.1:{port}/m/lecture-2/360p/video.m3u8?sig=file-only");
        let tools = crate::components::MediaTools::default();

        let probe = crate::downloader::probe_media(&client, &variant_360, None, &tools, &dir.join("tmp"), 20, 20)
            .await
            .expect("probe should still succeed on 360p variant");
        let formats = probe["formats"].as_array().expect("formats array");
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0]["resolution"], "360p (HLS single variant)");

        let outcome = download_hls_stream(
            &client,
            &variant_360,
            None,
            None,
            &dir.join("out"),
            &dir.join("tmp"),
            "Standalone 360p",
            false,
            2,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .expect("standalone 360p download should succeed");
        assert_eq!(std::fs::read(&outcome.file_path).unwrap(), b"ONLY-360P-BYTES");

        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
