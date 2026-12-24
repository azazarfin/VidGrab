//! Finite metadata-only playlist expansion for the Pure-Rust engine.
//! Supports native JSON/M3U playlists directly in Rust and falls back to the optional
//! `yt-dlp --flat-playlist` sidecar for YouTube/Vimeo/site playlists.

use crate::auth::{validate_http_url, AuthContext};
use crate::components::MediaTools;
use crate::downloader::{is_extractor_site, DownloadError};
use reqwest::Client;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

pub const MAX_PLAYLIST_CHILDREN: usize = 128;
pub const MAX_PLAYLIST_POSITION: usize = 4096;

#[derive(Clone, Debug)]
pub struct PlaylistEntry {
    pub position: usize,
    pub url: String,
    pub title: Option<String>,
    pub thumbnail_url: Option<String>,
    pub duration: Option<f64>,
}

#[derive(Clone, Debug)]
pub struct ExpandedPlaylist {
    pub title: Option<String>,
    pub uploader: Option<String>,
    pub entries: Vec<PlaylistEntry>,
}

/// Validate and parse a `playlist_items` specification such as `"1-3,5,8-10"`.
pub fn parse_playlist_selection(selection: Option<&str>) -> Result<Option<Vec<usize>>, DownloadError> {
    let Some(raw) = selection else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(DownloadError::permanent(
            "BAD_REQUEST",
            "Playlist selection must be a bounded positive item list",
        ));
    }
    let mut positions = BTreeSet::new();
    for part in trimmed.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(DownloadError::permanent(
                "BAD_REQUEST",
                "Use positive playlist items or ascending ranges",
            ));
        }
        let (start, end) = if let Some((a, b)) = part.split_once('-') {
            if b.contains('-') {
                return Err(DownloadError::permanent(
                    "BAD_REQUEST",
                    "Use positive playlist items or ascending ranges",
                ));
            }
            let s = parse_pos_int(a)?;
            let e = parse_pos_int(b)?;
            (s, e)
        } else {
            let s = parse_pos_int(part)?;
            (s, s)
        };
        if start == 0 || start > end || end > MAX_PLAYLIST_POSITION || (end - start) >= MAX_PLAYLIST_CHILDREN {
            return Err(DownloadError::permanent(
                "BAD_REQUEST",
                "Playlist positions or selected item count exceed their limits",
            ));
        }
        for pos in start..=end {
            positions.insert(pos);
            if positions.len() > MAX_PLAYLIST_CHILDREN {
                return Err(DownloadError::permanent(
                    "BAD_REQUEST",
                    "Select at most 128 playlist items",
                ));
            }
        }
    }
    Ok(Some(positions.into_iter().collect()))
}

fn parse_pos_int(s: &str) -> Result<usize, DownloadError> {
    if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DownloadError::permanent(
            "BAD_REQUEST",
            "Use positive playlist items or ascending ranges",
        ));
    }
    s.parse::<usize>()
        .map_err(|_| DownloadError::permanent("BAD_REQUEST", "Playlist item index out of range"))
}

fn apply_selection(
    raw_entries: Vec<PlaylistEntry>,
    selected: Option<&[usize]>,
) -> Result<Vec<PlaylistEntry>, DownloadError> {
    let filtered: Vec<PlaylistEntry> = match selected {
        Some(wanted) => {
            let wanted_set: BTreeSet<usize> = wanted.iter().copied().collect();
            let items: Vec<PlaylistEntry> = raw_entries
                .into_iter()
                .filter(|e| wanted_set.contains(&e.position))
                .collect();
            if items.len() != wanted.len() {
                return Err(DownloadError::permanent(
                    "UNSUPPORTED_MEDIA",
                    "Selected playlist entries are missing",
                ));
            }
            items
        }
        None => raw_entries.into_iter().take(MAX_PLAYLIST_CHILDREN).collect(),
    };
    if filtered.is_empty() || filtered.len() > MAX_PLAYLIST_CHILDREN {
        return Err(DownloadError::permanent(
            "UNSUPPORTED_MEDIA",
            "A playlist must select between 1 and 128 media items",
        ));
    }
    Ok(filtered)
}

pub fn parse_json_playlist(base_url: &str, text: &str) -> Option<ExpandedPlaylist> {
    let val: Value = serde_json::from_str(text).ok()?;
    let arr = val
        .get("entries")
        .or_else(|| val.get("items"))
        .and_then(Value::as_array)?;
    let base = Url::parse(base_url).ok()?;
    let title = val
        .get("title")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(512).collect());
    let uploader = val
        .get("uploader")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(512).collect());
    let mut entries = Vec::new();
    for (idx, item) in arr.iter().take(MAX_PLAYLIST_POSITION).enumerate() {
        let raw_url = item
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| item.get("webpage_url").and_then(Value::as_str))?;
        let resolved = base.join(raw_url.trim()).ok()?.to_string();
        if validate_http_url(&resolved).is_err() {
            continue;
        }
        let item_title = item
            .get("title")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(512).collect());
        let thumb = item
            .get("thumbnail_url")
            .or_else(|| item.get("thumbnail"))
            .and_then(Value::as_str)
            .and_then(|t| base.join(t.trim()).ok())
            .map(|u| u.to_string())
            .filter(|u| validate_http_url(u).is_ok());
        let duration = item.get("duration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d >= 0.0);
        entries.push(PlaylistEntry {
            position: idx + 1,
            url: resolved,
            title: item_title,
            thumbnail_url: thumb,
            duration,
        });
    }
    if entries.is_empty() {
        return None;
    }
    Some(ExpandedPlaylist {
        title,
        uploader,
        entries,
    })
}

/// Parse a non-HLS M3U / plain-text multi-URL playlist natively in Rust.
pub fn parse_m3u_playlist(base_url: &str, text: &str) -> Option<ExpandedPlaylist> {
    // Do NOT misclassify an HLS media/master stream as a multi-item playlist.
    if text.contains("#EXT-X-TARGETDURATION")
        || text.contains("#EXT-X-STREAM-INF")
        || text.contains("#EXT-X-MEDIA-SEQUENCE")
        || text.contains("#EXT-X-ENDLIST")
        || text.contains("#EXT-X-VERSION")
        || text.contains("#EXT-X-PLAYLIST-TYPE")
        || text.contains("#EXT-X-KEY")
        || text.contains("#EXT-X-MAP")
    {
        return None;
    }
    let base = Url::parse(base_url).ok()?;
    let mut entries = Vec::new();
    let mut next_title: Option<String> = None;
    let mut next_duration: Option<f64> = None;
    let mut playlist_title: Option<String> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#PLAYLIST:") {
            let t = rest.trim();
            if !t.is_empty() {
                playlist_title = Some(t.chars().take(512).collect());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            if let Some((dur_s, title_s)) = rest.split_once(',') {
                next_duration = dur_s.trim().parse::<f64>().ok().filter(|d| *d >= 0.0 && d.is_finite());
                let t = title_s.trim();
                if !t.is_empty() {
                    next_title = Some(t.chars().take(512).collect());
                }
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Ok(resolved) = base.join(line) {
            let s = resolved.to_string();
            if validate_http_url(&s).is_ok() {
                entries.push(PlaylistEntry {
                    position: entries.len() + 1,
                    url: s,
                    title: next_title.take(),
                    thumbnail_url: None,
                    duration: next_duration.take(),
                });
                if entries.len() >= MAX_PLAYLIST_POSITION {
                    break;
                }
            }
        }
    }
    if entries.is_empty() {
        return None;
    }
    Some(ExpandedPlaylist {
        title: playlist_title,
        uploader: base.host_str().map(str::to_owned),
        entries,
    })
}

async fn expand_with_ytdlp(
    ytdlp: &Path,
    tools: &MediaTools,
    url: &str,
    auth: Option<&AuthContext>,
    temp_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<ExpandedPlaylist, DownloadError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(DownloadError::cancelled());
    }
    let cookie_file = if let Some(text) = auth.and_then(|a| a.netscape_cookies()) {
        let _ = tokio::fs::create_dir_all(temp_dir).await;
        let path = temp_dir.join(format!("pl-cookies-{}.txt", uuid::Uuid::new_v4()));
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
    } else {
        None
    };

    let mut cmd = tools.build_ytdlp_command(ytdlp);
    cmd.args([
        "--dump-single-json",
        "--flat-playlist",
        "--no-warnings",
        "--skip-download",
        "--socket-timeout",
        "15",
    ]);
    tools.apply_ytdlp_runtime_env(&mut cmd);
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
    if let Some(ref cf) = cookie_file {
        cmd.arg("--cookies").arg(cf);
    }
    cmd.arg(url);

    let output = cmd.output().await;
    if let Some(ref cf) = cookie_file {
        let _ = tokio::fs::remove_file(cf).await;
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(DownloadError::cancelled());
    }

    let output = output.map_err(|e| DownloadError::permanent("COMPONENT_MISSING", e.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("401") || stderr.contains("403") || stderr.to_ascii_lowercase().contains("sign in") {
            return Err(DownloadError::auth_required(
                "Authentication required to expand this playlist",
            ));
        }
        return Err(DownloadError::permanent(
            "UNSUPPORTED_MEDIA",
            stderr.lines().last().unwrap_or("yt-dlp failed expanding playlist"),
        ));
    }

    let info: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", format!("Invalid yt-dlp playlist JSON: {e}")))?;
    let Some(raw_entries) = info.get("entries").and_then(Value::as_array) else {
        return Err(DownloadError::permanent(
            "UNSUPPORTED_MEDIA",
            "Expected a finite playlist with explicit media entries",
        ));
    };

    let mut entries = Vec::new();
    for (idx, e) in raw_entries.iter().take(MAX_PLAYLIST_POSITION).enumerate() {
        let Some(child_url) = e
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| e.get("webpage_url").and_then(Value::as_str))
        else {
            continue;
        };
        if validate_http_url(child_url).is_err() {
            continue;
        }
        entries.push(PlaylistEntry {
            position: idx + 1,
            url: child_url.to_owned(),
            title: e
                .get("title")
                .and_then(Value::as_str)
                .map(|s| s.chars().take(512).collect()),
            thumbnail_url: e
                .get("thumbnail")
                .and_then(Value::as_str)
                .filter(|u| validate_http_url(u).is_ok())
                .map(str::to_owned),
            duration: e.get("duration").and_then(Value::as_f64).filter(|d| d.is_finite() && *d >= 0.0),
        });
    }

    Ok(ExpandedPlaylist {
        title: info
            .get("title")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(512).collect()),
        uploader: info
            .get("uploader")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(512).collect()),
        entries,
    })
}

pub async fn expand_playlist_url(
    client: &Client,
    url: &str,
    selection: Option<&str>,
    auth: Option<&AuthContext>,
    tools: &MediaTools,
    temp_dir: &Path,
    cancelled: &AtomicBool,
) -> Result<ExpandedPlaylist, DownloadError> {
    let selected = parse_playlist_selection(selection)?;

    if is_extractor_site(url) {
        let Some(ref ytdlp) = tools.ytdlp else {
            return Err(DownloadError::permanent(
                "COMPONENT_MISSING",
                "Site playlists require yt-dlp; install yt-dlp from Diagnostics → Optional media tools",
            ));
        };
        let mut expanded = expand_with_ytdlp(ytdlp, tools, url, auth, temp_dir, cancelled).await?;
        expanded.entries = apply_selection(expanded.entries, selected.as_deref())?;
        return Ok(expanded);
    }

    // Native Rust fetch for JSON or M3U/plain-text playlists.
    let mut req = client.get(url);
    if let Some(ctx) = auth {
        req = req.headers(ctx.build_headers_for_url(url));
    }
    if let Ok(resp) = req.send().await {
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(DownloadError::auth_required(format!(
                "Server returned HTTP {status} expanding playlist"
            )));
        }
        if status < 400 {
            let ct = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let body = resp.text().await.unwrap_or_default();
            if ct.contains("json") || body.trim_start().starts_with('{') {
                if let Some(mut expanded) = parse_json_playlist(url, &body) {
                    expanded.entries = apply_selection(expanded.entries, selected.as_deref())?;
                    return Ok(expanded);
                }
            }
            if ct.contains("mpegurl") || ct.contains("text/plain") || url.to_ascii_lowercase().ends_with(".m3u") {
                if let Some(mut expanded) = parse_m3u_playlist(url, &body) {
                    expanded.entries = apply_selection(expanded.entries, selected.as_deref())?;
                    return Ok(expanded);
                }
            }
        }
    }

    if let Some(ref ytdlp) = tools.ytdlp {
        let mut expanded = expand_with_ytdlp(ytdlp, tools, url, auth, temp_dir, cancelled).await?;
        expanded.entries = apply_selection(expanded.entries, selected.as_deref())?;
        return Ok(expanded);
    }

    Err(DownloadError::permanent(
        "UNSUPPORTED_MEDIA",
        "URL is not a JSON/M3U playlist and yt-dlp is not installed",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_playlist_selection_ranges_and_bounds() {
        assert_eq!(parse_playlist_selection(None).unwrap(), None);
        assert_eq!(parse_playlist_selection(Some("1-3,5,7-8")).unwrap(), Some(vec![1, 2, 3, 5, 7, 8]));
        assert!(parse_playlist_selection(Some("0")).is_err());
        assert!(parse_playlist_selection(Some("5-2")).is_err());
        assert!(parse_playlist_selection(Some("1-200")).is_err());
        assert!(parse_playlist_selection(Some("")).is_err());
    }

    #[test]
    fn parses_json_and_m3u_playlists_without_misclassifying_hls() {
        let json_body = r#"{
            "title": "Course Lectures",
            "entries": [
                {"url": "/ep1.mp4", "title": "Lecture 1", "duration": 120},
                {"url": "https://cdn.example.com/ep2.mp4", "title": "Lecture 2"}
            ]
        }"#;
        let parsed = parse_json_playlist("https://cdn.example.com/list.json", json_body).unwrap();
        assert_eq!(parsed.title.as_deref(), Some("Course Lectures"));
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].url, "https://cdn.example.com/ep1.mp4");

        let m3u = "#EXTM3U\n#PLAYLIST:Mix\n#EXTINF:30,Track A\na.mp3\n#EXTINF:45,Track B\nb.mp3\n";
        let pl = parse_m3u_playlist("https://cdn.example.com/mix.m3u", m3u).unwrap();
        assert_eq!(pl.title.as_deref(), Some("Mix"));
        assert_eq!(pl.entries.len(), 2);
        assert_eq!(pl.entries[1].title.as_deref(), Some("Track B"));

        let hls = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\nseg1.ts\n";
        assert!(parse_m3u_playlist("https://cdn.example.com/stream.m3u8", hls).is_none());
    }
}
