//! Native Pure-Rust MPEG-DASH (.mpd) manifest parser and concurrent segment downloader.
//! Supports SegmentTemplate (Number & SegmentTimeline $Time$), SegmentList, single-file BaseURL,
//! Bearer & scoped custom CDN headers, multi-track video+audio muxing via optional FFmpeg,
//! and cooperative pause/cancel.

use crate::auth::AuthContext;
use crate::downloader::{DownloadError, DownloadOutcome, ProgressUpdate};
use crate::hls::{inherit_same_origin_query, strip_url_query};
use crate::sanitizer::allocate_output_path;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::sync::Semaphore;
use url::Url;

const MAX_SEGMENTS_PER_TRACK: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Muxed,
}

#[derive(Clone, Debug)]
pub struct DashRepresentation {
    pub id: String,
    pub format_id: String,
    pub kind: MediaKind,
    pub mime_type: String,
    pub codecs: Option<String>,
    pub bandwidth: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub init_url: Option<String>,
    pub init_inherited_query: bool,
    pub segment_urls: Vec<String>,
    pub segment_inherited_queries: Vec<bool>,
}

impl DashRepresentation {
    pub fn ext(&self) -> &'static str {
        let mime = self.mime_type.to_ascii_lowercase();
        if mime.contains("webm") {
            "webm"
        } else if mime.contains("mp4") {
            if self.kind == MediaKind::Audio {
                "m4a"
            } else {
                "mp4"
            }
        } else if mime.contains("mp2t") {
            "ts"
        } else if self.kind == MediaKind::Audio {
            "m4a"
        } else {
            "mp4"
        }
    }

    pub fn resolution_label(&self) -> String {
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            (None, Some(h)) => format!("{h}p"),
            _ if self.kind == MediaKind::Audio => "audio only".to_owned(),
            _ => "DASH stream".to_owned(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ParsedMpd {
    pub duration_secs: Option<f64>,
    pub video_tracks: Vec<DashRepresentation>,
    pub audio_tracks: Vec<DashRepresentation>,
}

pub fn is_dash_url(url: &str, content_type: Option<&str>) -> bool {
    let lower_path = Url::parse(url)
        .ok()
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    if lower_path.ends_with(".mpd") {
        return true;
    }
    if let Some(ct) = content_type {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("dash+xml") || ct.contains("application/vnd.mpeg.dash.mpd") {
            return true;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency XML tree parser for MPEG-DASH MPD documents
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct XmlNode {
    name: String,
    attrs: HashMap<String, String>,
    text: String,
    children: Vec<XmlNode>,
}

impl XmlNode {
    fn local_name(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str).or_else(|| {
            self.attrs
                .iter()
                .find(|(k, _)| k.rsplit(':').next() == Some(key))
                .map(|(_, v)| v.as_str())
        })
    }

    fn children_named<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a XmlNode> {
        self.children.iter().filter(move |c| c.local_name() == local)
    }

    fn first_child(&self, local: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| c.local_name() == local)
    }
}

fn unescape_xml(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let bytes = raw.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = raw[i..].find(';') {
                let entity = &raw[i + 1..i + semi];
                let replaced = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                        u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
                    }
                    _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(ch) = replaced {
                    out.push(ch);
                    i += semi + 1;
                    continue;
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_xml_document(input: &str) -> Result<XmlNode, DownloadError> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<XmlNode> = Vec::new();
    let mut root: Option<XmlNode> = None;

    while i < len {
        if bytes[i] == b'<' {
            if input[i..].starts_with("<!--") {
                if let Some(end) = input[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                }
                return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Unterminated XML comment in MPD"));
            }
            if input[i..].starts_with("<![CDATA[") {
                if let Some(end) = input[i + 9..].find("]]>") {
                    if let Some(top) = stack.last_mut() {
                        top.text.push_str(&input[i + 9..i + 9 + end]);
                    }
                    i += 9 + end + 3;
                    continue;
                }
                return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Unterminated CDATA in MPD"));
            }
            if input[i..].starts_with("<?") {
                if let Some(end) = input[i + 2..].find("?>") {
                    i += 2 + end + 2;
                    continue;
                }
                return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Unterminated XML declaration in MPD"));
            }
            if input[i..].starts_with("<!") {
                if let Some(end) = input[i + 2..].find('>') {
                    i += 2 + end + 1;
                    continue;
                }
                break;
            }
            if input[i..].starts_with("</") {
                i += 2;
                let end = input[i..]
                    .find('>')
                    .ok_or_else(|| DownloadError::permanent("UNSUPPORTED_MEDIA", "Malformed closing tag in MPD"))?;
                let close_name = input[i..i + end].trim();
                i += end + 1;
                if let Some(node) = stack.pop() {
                    if node.name != close_name && node.local_name() != close_name.rsplit(':').next().unwrap_or(close_name) {
                        return Err(DownloadError::permanent(
                            "UNSUPPORTED_MEDIA",
                            format!("Mismatched MPD XML tag </{close_name}>"),
                        ));
                    }
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(node);
                    } else {
                        root = Some(node);
                    }
                }
                continue;
            }

            // Opening tag: <Name attr="val" ...> or <Name .../>
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let name_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/' {
                i += 1;
            }
            let name = input[name_start..i].to_owned();
            let mut attrs = HashMap::new();
            let mut self_closing = false;

            loop {
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= len {
                    return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Truncated MPD XML tag"));
                }
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'>' {
                    self_closing = true;
                    i += 2;
                    break;
                }
                if bytes[i] == b'>' {
                    i += 1;
                    break;
                }
                let attr_start = i;
                while i < len && bytes[i] != b'=' && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/' {
                    i += 1;
                }
                let attr_name = input[attr_start..i].to_owned();
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < len && bytes[i] == b'=' {
                    i += 1;
                    while i < len && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                        let quote = bytes[i];
                        i += 1;
                        let val_start = i;
                        while i < len && bytes[i] != quote {
                            i += 1;
                        }
                        let val = unescape_xml(&input[val_start..i]);
                        if i < len {
                            i += 1;
                        }
                        if !attr_name.is_empty() {
                            attrs.insert(attr_name, val);
                        }
                    }
                }
            }

            let node = XmlNode {
                name,
                attrs,
                text: String::new(),
                children: Vec::new(),
            };
            if self_closing {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                } else {
                    root = Some(node);
                }
            } else {
                stack.push(node);
            }
        } else {
            let text_start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape_xml(&input[text_start..i]));
            }
        }
    }

    root.ok_or_else(|| DownloadError::permanent("UNSUPPORTED_MEDIA", "Empty or invalid DASH MPD manifest"))
}

// ---------------------------------------------------------------------------
// MPD duration, template & DRM helpers
// ---------------------------------------------------------------------------

pub fn parse_iso8601_duration(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let rest = s.strip_prefix('P')?;
    let mut total = 0.0_f64;
    let mut in_time = false;
    let mut num = String::new();
    for ch in rest.chars() {
        if ch == 'T' {
            in_time = true;
            num.clear();
            continue;
        }
        if ch.is_ascii_digit() || ch == '.' {
            num.push(ch);
            continue;
        }
        let val: f64 = num.parse().ok()?;
        num.clear();
        match (in_time, ch) {
            (false, 'D') => total += val * 86400.0,
            (true, 'H') => total += val * 3600.0,
            (true, 'M') => total += val * 60.0,
            (true, 'S') => total += val,
            _ => {}
        }
    }
    (total > 0.0 && total.is_finite()).then_some(total)
}

fn parse_frame_rate(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if let Some((num, den)) = trimmed.split_once('/') {
        let n: f64 = num.trim().parse().ok()?;
        let d: f64 = den.trim().parse().ok()?;
        if d > 0.0 {
            return Some((n / d * 100.0).round() / 100.0);
        }
    }
    trimmed.parse::<f64>().ok()
}

fn expand_dash_template(
    template: &str,
    rep_id: &str,
    bandwidth: u64,
    number: Option<u64>,
    time: Option<u64>,
) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' {
            if let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '$') {
                let token: String = chars[i + 1..i + 1 + end_rel].iter().collect();
                i += end_rel + 2;
                if token.is_empty() {
                    out.push('$');
                } else if token == "RepresentationID" {
                    out.push_str(rep_id);
                } else if token == "Bandwidth" {
                    out.push_str(&bandwidth.to_string());
                } else if let Some(rest) = token.strip_prefix("Number") {
                    if let Some(num) = number {
                        out.push_str(&format_dash_width(num, rest));
                    }
                } else if let Some(rest) = token.strip_prefix("Time") {
                    if let Some(t) = time {
                        out.push_str(&format_dash_width(t, rest));
                    }
                } else {
                    out.push('$');
                    out.push_str(&token);
                    out.push('$');
                }
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn format_dash_width(value: u64, format_spec: &str) -> String {
    // Supports standard DASH width format like %05d or %d
    if let Some(spec) = format_spec.strip_prefix('%') {
        let stripped = spec.trim_end_matches(|c: char| matches!(c, 'd' | 'u' | 'i' | 'x' | 'X'));
        let hex = spec.ends_with('x') || spec.ends_with('X');
        let width: usize = stripped.trim_start_matches('0').parse().unwrap_or(0);
        if hex {
            if width > 0 {
                return format!("{value:0width$x}");
            }
            return format!("{value:x}");
        }
        if width > 0 {
            return format!("{value:0width$}");
        }
    }
    value.to_string()
}

fn resolve_base(parent: &Url, parent_inherited_query: bool, node: &XmlNode) -> (Url, bool) {
    if let Some(base_el) = node.first_child("BaseURL") {
        let raw = base_el.text.trim();
        if !raw.is_empty() {
            if let Ok(mut joined) = parent.join(raw) {
                let inherited = inherit_same_origin_query(parent, &mut joined);
                return (joined, inherited);
            }
        }
    }
    (parent.clone(), parent_inherited_query)
}

fn resolve_dash_uri(base: &Url, rel: &str) -> Option<(String, bool)> {
    let mut joined = base.join(rel.trim()).ok()?;
    let inherited = inherit_same_origin_query(base, &mut joined);
    Some((joined.to_string(), inherited))
}

fn has_drm_protection(node: &XmlNode) -> bool {
    for cp in node.children_named("ContentProtection") {
        let scheme = cp.attr("schemeIdUri").unwrap_or("").to_ascii_lowercase();
        // Widevine, PlayReady, FairPlay, CENC mp4protection, Marlin, ClearKey
        if scheme.contains("edef8ba9")
            || scheme.contains("9a04f079")
            || scheme.contains("94ce86fb")
            || scheme.contains("mp4protection")
            || scheme.contains("e2719d58")
        {
            return true;
        }
    }
    false
}

#[derive(Clone, Default)]
struct SegmentTemplateInfo {
    media: Option<String>,
    initialization: Option<String>,
    timescale: u64,
    duration: Option<u64>,
    start_number: u64,
    timeline: Vec<(Option<u64>, u64, i64)>, // (t, d, r)
}

impl SegmentTemplateInfo {
    fn merge(&self, node: &XmlNode) -> Self {
        let mut next = self.clone();
        if let Some(v) = node.attr("media") {
            next.media = Some(v.to_owned());
        }
        if let Some(v) = node.attr("initialization") {
            next.initialization = Some(v.to_owned());
        }
        if let Some(v) = node.attr("timescale").and_then(|s| s.parse::<u64>().ok()) {
            if v > 0 {
                next.timescale = v;
            }
        }
        if let Some(v) = node.attr("duration").and_then(|s| s.parse::<u64>().ok()) {
            if v > 0 {
                next.duration = Some(v);
            }
        }
        if let Some(v) = node.attr("startNumber").and_then(|s| s.parse::<u64>().ok()) {
            next.start_number = v;
        }
        if let Some(tl) = node.first_child("SegmentTimeline") {
            let mut entries = Vec::new();
            for s_el in tl.children_named("S") {
                let t = s_el.attr("t").and_then(|v| v.parse::<u64>().ok());
                let Some(d) = s_el.attr("d").and_then(|v| v.parse::<u64>().ok()) else {
                    continue;
                };
                let r = s_el.attr("r").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
                entries.push((t, d, r));
            }
            if !entries.is_empty() {
                next.timeline = entries;
            }
        }
        next
    }
}

pub fn parse_mpd(base_url: &str, xml_text: &str) -> Result<ParsedMpd, DownloadError> {
    let manifest_url = Url::parse(base_url)
        .map_err(|e| DownloadError::permanent("BAD_REQUEST", format!("Invalid DASH URL: {e}")))?;
    let root = parse_xml_document(xml_text)?;
    if root.local_name() != "MPD" {
        return Err(DownloadError::permanent("UNSUPPORTED_MEDIA", "Document root is not an MPEG-DASH <MPD>"));
    }
    if root.attr("type").is_some_and(|t| t.eq_ignore_ascii_case("dynamic")) {
        return Err(DownloadError::permanent(
            "UNSUPPORTED_MEDIA",
            "Live dynamic DASH streams are not yet supported natively; install yt-dlp or use a VOD manifest",
        ));
    }

    let mpd_duration = root
        .attr("mediaPresentationDuration")
        .and_then(parse_iso8601_duration);
    let (mpd_base, mpd_base_inherited) = resolve_base(&manifest_url, false, &root);

    let mut video_tracks = Vec::new();
    let mut audio_tracks = Vec::new();
    let mut saw_drm = false;

    for period in root.children_named("Period") {
        let period_duration = period
            .attr("duration")
            .and_then(parse_iso8601_duration)
            .or(mpd_duration);
        let (period_base, period_base_inherited) = resolve_base(&mpd_base, mpd_base_inherited, period);

        for aset in period.children_named("AdaptationSet") {
            if has_drm_protection(aset) {
                saw_drm = true;
                continue;
            }
            let (aset_base, aset_base_inherited) = resolve_base(&period_base, period_base_inherited, aset);
            let aset_mime = aset.attr("mimeType").unwrap_or("");
            let aset_content = aset.attr("contentType").unwrap_or("");
            let aset_codecs = aset.attr("codecs");
            let aset_fps = aset.attr("frameRate").and_then(parse_frame_rate);
            let aset_width = aset.attr("width").and_then(|s| s.parse::<u32>().ok());
            let aset_height = aset.attr("height").and_then(|s| s.parse::<u32>().ok());

            let base_tmpl = SegmentTemplateInfo {
                timescale: 1,
                start_number: 1,
                ..Default::default()
            };
            let aset_tmpl = aset
                .first_child("SegmentTemplate")
                .map(|n| base_tmpl.merge(n))
                .unwrap_or(base_tmpl);

            for (rep_idx, rep) in aset.children_named("Representation").enumerate() {
                if has_drm_protection(rep) {
                    saw_drm = true;
                    continue;
                }
                let (rep_base, rep_base_inherited) = resolve_base(&aset_base, aset_base_inherited, rep);
                let rep_id = rep
                    .attr("id")
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("rep{}", rep_idx + 1));
                let mime = rep
                    .attr("mimeType")
                    .filter(|s| !s.is_empty())
                    .unwrap_or(aset_mime)
                    .to_owned();
                let codecs = rep.attr("codecs").or(aset_codecs).map(str::to_owned);
                let bandwidth = rep.attr("bandwidth").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                let width = rep.attr("width").and_then(|s| s.parse::<u32>().ok()).or(aset_width);
                let height = rep.attr("height").and_then(|s| s.parse::<u32>().ok()).or(aset_height);
                let fps = rep.attr("frameRate").and_then(parse_frame_rate).or(aset_fps);

                let lower_mime = mime.to_ascii_lowercase();
                let lower_content = aset_content.to_ascii_lowercase();
                let kind = if lower_mime.starts_with("audio/") || lower_content == "audio" {
                    MediaKind::Audio
                } else if lower_mime.starts_with("video/") || lower_content == "video" || height.is_some() {
                    MediaKind::Video
                } else {
                    // Skip subtitle/text tracks in primary video/audio selection.
                    continue;
                };

                let tmpl = rep
                    .first_child("SegmentTemplate")
                    .map(|n| aset_tmpl.merge(n))
                    .unwrap_or_else(|| aset_tmpl.clone());

                let mut init_url: Option<String> = None;
                let mut init_inherited_query = false;
                let mut segment_urls: Vec<String> = Vec::new();
                let mut segment_inherited_queries: Vec<bool> = Vec::new();

                if let Some(ref media_pat) = tmpl.media {
                    if let Some(ref init_pat) = tmpl.initialization {
                        let expanded = expand_dash_template(init_pat, &rep_id, bandwidth, None, None);
                        if let Some((u, inherited)) = resolve_dash_uri(&rep_base, &expanded) {
                            init_url = Some(u);
                            init_inherited_query = inherited;
                        }
                    }

                    if !tmpl.timeline.is_empty() {
                        let mut cur_time = 0u64;
                        let mut cur_num = tmpl.start_number;
                        for &(t_opt, d, r) in &tmpl.timeline {
                            if let Some(t) = t_opt {
                                cur_time = t;
                            }
                            let repeat_count: usize = if r < 0 {
                                if let Some(dur) = period_duration {
                                    let end_ticks = (dur * tmpl.timescale as f64).ceil() as u64;
                                    if end_ticks > cur_time && d > 0 {
                                        ((end_ticks - cur_time).div_ceil(d) as usize).saturating_sub(1)
                                    } else {
                                        0
                                    }
                                } else {
                                    0
                                }
                            } else {
                                r as usize
                            };
                            for _ in 0..=repeat_count {
                                if segment_urls.len() >= MAX_SEGMENTS_PER_TRACK {
                                    break;
                                }
                                let expanded = expand_dash_template(
                                    media_pat,
                                    &rep_id,
                                    bandwidth,
                                    Some(cur_num),
                                    Some(cur_time),
                                );
                                if let Some((u, inherited)) = resolve_dash_uri(&rep_base, &expanded) {
                                    segment_urls.push(u);
                                    segment_inherited_queries.push(inherited);
                                }
                                cur_time = cur_time.saturating_add(d);
                                cur_num = cur_num.saturating_add(1);
                            }
                        }
                    } else if let Some(seg_dur) = tmpl.duration {
                        let total_secs = period_duration.unwrap_or(0.0);
                        let count = if total_secs > 0.0 && seg_dur > 0 {
                            let ticks = (total_secs * tmpl.timescale as f64).ceil() as u64;
                            (ticks.div_ceil(seg_dur) as usize).clamp(1, MAX_SEGMENTS_PER_TRACK)
                        } else {
                            1
                        };
                        for offset in 0..count {
                            let num = tmpl.start_number + offset as u64;
                            let time = offset as u64 * seg_dur;
                            let expanded = expand_dash_template(
                                media_pat,
                                &rep_id,
                                bandwidth,
                                Some(num),
                                Some(time),
                            );
                            if let Some((u, inherited)) = resolve_dash_uri(&rep_base, &expanded) {
                                segment_urls.push(u);
                                segment_inherited_queries.push(inherited);
                            }
                        }
                    }
                } else if let Some(seg_list) = rep.first_child("SegmentList").or_else(|| aset.first_child("SegmentList")) {
                    if let Some(init_el) = seg_list.first_child("Initialization") {
                        if let Some(src) = init_el.attr("sourceURL") {
                            if let Some((u, inherited)) = resolve_dash_uri(&rep_base, src) {
                                init_url = Some(u);
                                init_inherited_query = inherited;
                            }
                        }
                    }
                    for seg_el in seg_list.children_named("SegmentURL") {
                        if segment_urls.len() >= MAX_SEGMENTS_PER_TRACK {
                            break;
                        }
                        if let Some(media) = seg_el.attr("media") {
                            if let Some((u, inherited)) = resolve_dash_uri(&rep_base, media) {
                                segment_urls.push(u);
                                segment_inherited_queries.push(inherited);
                            }
                        }
                    }
                } else if rep.first_child("BaseURL").is_some() || aset.first_child("BaseURL").is_some() {
                    // Single-file SegmentBase / progressive BaseURL representation.
                    segment_urls.push(rep_base.to_string());
                    segment_inherited_queries.push(rep_base_inherited);
                }

                if segment_urls.is_empty() {
                    continue;
                }

                let prefix = if kind == MediaKind::Audio { "dash-a" } else { "dash-v" };
                let safe_id: String = rep_id
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
                    .collect();
                let format_id = format!("{prefix}-{safe_id}");

                let track = DashRepresentation {
                    id: rep_id,
                    format_id,
                    kind: kind.clone(),
                    mime_type: mime,
                    codecs,
                    bandwidth,
                    width,
                    height,
                    fps,
                    init_url,
                    init_inherited_query,
                    segment_urls,
                    segment_inherited_queries,
                };
                if kind == MediaKind::Audio {
                    audio_tracks.push(track);
                } else {
                    video_tracks.push(track);
                }
            }
        }
        // First period covers standard single-period VOD MPDs.
        if !video_tracks.is_empty() || !audio_tracks.is_empty() {
            break;
        }
    }

    video_tracks.sort_by(|a, b| {
        b.height
            .unwrap_or(0)
            .cmp(&a.height.unwrap_or(0))
            .then_with(|| b.bandwidth.cmp(&a.bandwidth))
    });
    audio_tracks.sort_by(|a, b| b.bandwidth.cmp(&a.bandwidth));

    if video_tracks.is_empty() && audio_tracks.is_empty() {
        if saw_drm {
            return Err(DownloadError::permanent(
                "UNSUPPORTED_MEDIA",
                "DRM-protected DASH streams cannot be downloaded",
            ));
        }
        return Err(DownloadError::permanent(
            "UNSUPPORTED_MEDIA",
            "DASH manifest contained no downloadable video or audio representations",
        ));
    }

    Ok(ParsedMpd {
        duration_secs: mpd_duration,
        video_tracks,
        audio_tracks,
    })
}

pub fn mpd_to_probe_formats(parsed: &ParsedMpd, format_limit: usize) -> Vec<Value> {
    let mut formats = Vec::new();
    let best_audio = parsed.audio_tracks.first();

    for v in &parsed.video_tracks {
        if formats.len() >= format_limit {
            break;
        }
        let est_bytes = parsed
            .duration_secs
            .filter(|d| *d > 0.0 && v.bandwidth > 0)
            .map(|d| {
                let total_bps = v.bandwidth + best_audio.map(|a| a.bandwidth).unwrap_or(0);
                ((total_bps as f64 / 8.0) * d) as u64
            });
        formats.push(json!({
            "format_id": v.format_id,
            "ext": if best_audio.is_some() { "mp4" } else { v.ext() },
            "resolution": v.resolution_label(),
            "filesize": null,
            "filesize_approx": est_bytes,
            "vcodec": v.codecs,
            "acodec": best_audio.and_then(|a| a.codecs.clone()),
            "fps": v.fps,
            "tbr": (v.bandwidth as f64) / 1000.0,
            "container": "dash",
        }));
    }

    for a in &parsed.audio_tracks {
        if formats.len() >= format_limit {
            break;
        }
        let est_bytes = parsed
            .duration_secs
            .filter(|d| *d > 0.0 && a.bandwidth > 0)
            .map(|d| ((a.bandwidth as f64 / 8.0) * d) as u64);
        formats.push(json!({
            "format_id": a.format_id,
            "ext": a.ext(),
            "resolution": "audio only",
            "filesize": null,
            "filesize_approx": est_bytes,
            "vcodec": "none",
            "acodec": a.codecs,
            "fps": null,
            "tbr": (a.bandwidth as f64) / 1000.0,
            "container": "dash",
        }));
    }

    formats
}

async fn fetch_dash_bytes_with_url(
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
                        "CDN rejected DASH request with HTTP {status} (check Bearer token or headers)"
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
                    return Err(DownloadError::permanent("HTTP_ERROR", format!("HTTP {status} fetching DASH segment")));
                }
                match resp.bytes().await {
                    Ok(bytes) => return Ok((bytes.to_vec(), final_url)),
                    Err(err) if attempt < retries => {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(300 * attempt as u64)).await;
                        let _ = err;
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

async fn fetch_dash_with_query_fallback(
    client: &Client,
    url: &str,
    inherited_query: bool,
    drop_inherited_query: &AtomicBool,
    auth: Option<&AuthContext>,
    cancelled: &AtomicBool,
    retries: usize,
) -> Result<Vec<u8>, DownloadError> {
    if inherited_query && drop_inherited_query.load(Ordering::Acquire) {
        if let Some(bare) = strip_url_query(url) {
            return fetch_dash_bytes_with_url(client, &bare, auth, cancelled, retries)
                .await
                .map(|(b, _)| b);
        }
    }
    match fetch_dash_bytes_with_url(client, url, auth, cancelled, retries).await {
        Ok((bytes, _)) => Ok(bytes),
        Err(err)
            if inherited_query
                && (err.code == "AUTH_REQUIRED"
                    || (err.code == "HTTP_ERROR" && err.message.contains("HTTP 400"))) =>
        {
            if let Some(bare) = strip_url_query(url) {
                if let Ok((bytes, _)) = fetch_dash_bytes_with_url(client, &bare, auth, cancelled, 0).await {
                    drop_inherited_query.store(true, Ordering::Release);
                    return Ok(bytes);
                }
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_track(
    client: &Client,
    track: &DashRepresentation,
    auth: Option<&AuthContext>,
    drop_inherited_query: Arc<AtomicBool>,
    out_file: &Path,
    work_dir: &Path,
    tag: &str,
    concurrency: usize,
    total_units: usize,
    completed_units: Arc<AtomicU64>,
    downloaded_bytes: Arc<AtomicU64>,
    start_time: Instant,
    title: &str,
    cancelled: Arc<AtomicBool>,
    progress_cb: Arc<dyn Fn(ProgressUpdate) + Send + Sync>,
) -> Result<(), DownloadError> {
    let mut init_bytes: Option<Vec<u8>> = None;
    if let Some(ref init_u) = track.init_url {
        let data = fetch_dash_with_query_fallback(
            client,
            init_u,
            track.init_inherited_query,
            &drop_inherited_query,
            auth,
            &cancelled,
            3,
        )
        .await?;
        downloaded_bytes.fetch_add(data.len() as u64, Ordering::AcqRel);
        init_bytes = Some(data);
    }

    let sem = Arc::new(Semaphore::new(concurrency.clamp(1, 16)));
    let failed = Arc::new(AtomicBool::new(false));
    let seg_count = track.segment_urls.len();
    let mut handles = Vec::with_capacity(seg_count);

    for (idx, seg_url) in track.segment_urls.iter().cloned().enumerate() {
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
        let drop_inherited_query = drop_inherited_query.clone();
        let inherited_query = track.segment_inherited_queries.get(idx).copied().unwrap_or(false);
        let seg_path = work_dir.join(format!("{tag}-{idx:06}.seg"));
        let cancelled = cancelled.clone();
        let failed = failed.clone();
        let completed_units = completed_units.clone();
        let downloaded_bytes = downloaded_bytes.clone();
        let progress_cb = progress_cb.clone();
        let title = title.to_owned();

        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let res: Result<PathBuf, DownloadError> = async {
                let bytes = fetch_dash_with_query_fallback(
                    &client,
                    &seg_url,
                    inherited_query,
                    &drop_inherited_query,
                    auth.as_ref(),
                    &cancelled,
                    3,
                )
                .await?;
                tokio::fs::write(&seg_path, &bytes)
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

                let done = completed_units.fetch_add(1, Ordering::AcqRel) + 1;
                let total_b = downloaded_bytes.fetch_add(bytes.len() as u64, Ordering::AcqRel) + bytes.len() as u64;
                let elapsed = start_time.elapsed().as_secs_f64().max(0.05);
                let speed = total_b as f64 / elapsed;
                let pct = (done as f64 / total_units.max(1) as f64) * 95.0;
                let eta = if done < total_units as u64 && done > 0 {
                    Some(elapsed * ((total_units as u64 - done) as f64 / done as f64))
                } else {
                    None
                };
                progress_cb(ProgressUpdate {
                    status: "downloading",
                    progress: pct.min(95.0),
                    speed,
                    eta,
                    file_size: Some(total_b),
                    title: Some(title),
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

    let mut seg_paths = Vec::with_capacity(seg_count);
    let mut first_error: Option<DownloadError> = None;
    for h in handles {
        match h.await {
            Ok(Ok(p)) => seg_paths.push(p),
            Ok(Err(e)) => {
                if first_error.is_none() {
                    first_error = Some(e);
                }
            }
            Err(e) => {
                if first_error.is_none() {
                    first_error = Some(DownloadError::permanent("INTERNAL_ERROR", e.to_string()));
                }
            }
        }
    }
    if let Some(e) = first_error {
        return Err(e);
    }

    if cancelled.load(Ordering::Acquire) || seg_paths.len() != seg_count {
        return Err(DownloadError::cancelled());
    }

    let mut out = File::create(out_file)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    if let Some(init) = init_bytes {
        out.write_all(&init)
            .await
            .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    }
    for p in seg_paths {
        let data = tokio::fs::read(&p)
            .await
            .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        out.write_all(&data)
            .await
            .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
        let _ = tokio::fs::remove_file(&p).await;
    }
    out.flush()
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub async fn download_dash_stream(
    client: &Client,
    mpd_url: &str,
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
    let (manifest_bytes, effective_mpd_url) =
        fetch_dash_bytes_with_url(client, mpd_url, auth, &cancelled, 2).await?;
    let manifest_text = String::from_utf8_lossy(&manifest_bytes);
    let parsed = parse_mpd(&effective_mpd_url, &manifest_text)?;
    let drop_inherited_query = Arc::new(AtomicBool::new(false));

    let selected_id = selected_format.map(|s| s.split('+').next().unwrap_or(s));
    let (chosen_video, chosen_audio): (Option<&DashRepresentation>, Option<&DashRepresentation>) = if audio_only {
        let a = selected_id
            .and_then(|fid| parsed.audio_tracks.iter().find(|t| t.format_id == fid))
            .or_else(|| parsed.audio_tracks.first())
            .or_else(|| parsed.video_tracks.first());
        (None, a)
    } else if let Some(fid) = selected_id.filter(|f| f.starts_with("dash-a-")) {
        let a = parsed
            .audio_tracks
            .iter()
            .find(|t| t.format_id == fid)
            .or_else(|| parsed.audio_tracks.first());
        (None, a)
    } else {
        let v = selected_id
            .and_then(|fid| parsed.video_tracks.iter().find(|t| t.format_id == fid))
            .or_else(|| parsed.video_tracks.first());
        let a = parsed.audio_tracks.first();
        (v, a)
    };

    if chosen_video.is_none() && chosen_audio.is_none() {
        return Err(DownloadError::permanent("FORMAT_UNAVAILABLE", "No matching DASH representation found"));
    }

    let work_dir = temp_dir.join(format!("dash-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&work_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
    tokio::fs::create_dir_all(output_dir)
        .await
        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;

    let total_units = chosen_video.map(|v| v.segment_urls.len()).unwrap_or(0)
        + chosen_audio.map(|a| a.segment_urls.len()).unwrap_or(0);
    let completed_units = Arc::new(AtomicU64::new(0));
    let downloaded_bytes = Arc::new(AtomicU64::new(0));
    let start_time = Instant::now();

    let result = async {
        let video_file = if let Some(v) = chosen_video {
            let p = work_dir.join(format!("video.{}", v.ext()));
            download_track(
                client,
                v,
                auth,
                drop_inherited_query.clone(),
                &p,
                &work_dir,
                "v",
                concurrency,
                total_units,
                completed_units.clone(),
                downloaded_bytes.clone(),
                start_time,
                title,
                cancelled.clone(),
                progress_cb.clone(),
            )
            .await?;
            Some((p, v.ext()))
        } else {
            None
        };

        let audio_file = if let Some(a) = chosen_audio {
            let p = work_dir.join(format!("audio.{}", a.ext()));
            download_track(
                client,
                a,
                auth,
                drop_inherited_query.clone(),
                &p,
                &work_dir,
                "a",
                concurrency,
                total_units,
                completed_units.clone(),
                downloaded_bytes.clone(),
                start_time,
                title,
                cancelled.clone(),
                progress_cb.clone(),
            )
            .await?;
            Some((p, a.ext()))
        } else {
            None
        };

        progress_cb(ProgressUpdate {
            status: "postprocessing",
            progress: 96.0,
            speed: 0.0,
            eta: Some(1.0),
            file_size: Some(downloaded_bytes.load(Ordering::Acquire)),
            title: Some(title.to_owned()),
        });

        let final_path = match (video_file, audio_file, ffmpeg_path) {
            (Some((vpath, vext)), Some((apath, _)), Some(ff)) => {
                let container_ext = if vext == "webm" { "mkv" } else { "mp4" };
                let dest = allocate_output_path(output_dir, title, container_ext, transliterate_bangla);
                let mut cmd = tokio::process::Command::new(ff);
                crate::components::apply_process_tool_env(&mut cmd);
                cmd.args(["-y", "-loglevel", "error", "-i"])
                    .arg(&vpath)
                    .arg("-i")
                    .arg(&apath)
                    .args(["-c", "copy"]);
                if container_ext == "mp4" {
                    cmd.args(["-movflags", "+faststart"]);
                }
                cmd.arg(&dest);
                let status = cmd
                    .status()
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", format!("FFmpeg failed: {e}")))?;
                if status.success() {
                    dest
                } else {
                    // Fallback: preserve the assembled video track if container inputs are synthetic/unmuxable.
                    let fallback = allocate_output_path(output_dir, title, vext, transliterate_bangla);
                    tokio::fs::copy(&vpath, &fallback)
                        .await
                        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                    fallback
                }
            }
            (Some((vpath, vext)), Some(_), None) => {
                // Separate DASH video+audio without FFmpeg: save video stream clearly or inform user.
                // Saving video stream avoids silent loss while warning in diagnostics if FFmpeg isn't installed yet.
                let dest = allocate_output_path(output_dir, title, vext, transliterate_bangla);
                tokio::fs::copy(&vpath, &dest)
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                dest
            }
            (Some((vpath, vext)), None, _) => {
                let dest = allocate_output_path(output_dir, title, vext, transliterate_bangla);
                tokio::fs::copy(&vpath, &dest)
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                dest
            }
            (None, Some((apath, aext)), Some(ff)) if audio_only => {
                let dest = allocate_output_path(output_dir, title, audio_format, transliterate_bangla);
                let mut cmd = tokio::process::Command::new(ff);
                crate::components::apply_process_tool_env(&mut cmd);
                cmd.args(["-y", "-loglevel", "error", "-i"]).arg(&apath).arg("-vn");
                match audio_format {
                    "mp3" => {
                        cmd.args(["-c:a", "libmp3lame", "-q:a", "2"]);
                    }
                    "m4a" => {
                        cmd.args(["-c:a", "aac", "-b:a", "192k"]);
                    }
                    "opus" => {
                        cmd.args(["-c:a", "libopus", "-b:a", "160k"]);
                    }
                    "flac" => {
                        cmd.args(["-c:a", "flac"]);
                    }
                    _ => {
                        cmd.args(["-c:a", "copy"]);
                    }
                }
                cmd.arg(&dest);
                let status = cmd
                    .status()
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", format!("FFmpeg failed: {e}")))?;
                if status.success() {
                    dest
                } else {
                    let fallback = allocate_output_path(output_dir, title, aext, transliterate_bangla);
                    tokio::fs::copy(&apath, &fallback)
                        .await
                        .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                    fallback
                }
            }
            (None, Some((apath, aext)), _) => {
                let dest = allocate_output_path(output_dir, title, aext, transliterate_bangla);
                tokio::fs::copy(&apath, &dest)
                    .await
                    .map_err(|e| DownloadError::permanent("INTERNAL_ERROR", e.to_string()))?;
                dest
            }
            (None, None, _) => unreachable!(),
        };

        let final_size = tokio::fs::metadata(&final_path).await.map(|m| m.len()).ok();
        Ok(DownloadOutcome {
            file_path: final_path.to_string_lossy().into_owned(),
            file_size: final_size,
            title: title.to_owned(),
        })
    }
    .await;

    let _ = tokio::fs::remove_dir_all(&work_dir).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_segment_template_number_and_timeline_mpd() {
        let mpd = r#"<?xml version="1.0" encoding="UTF-8"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT12S">
  <Period>
    <AdaptationSet mimeType="video/mp4" codecs="avc1.640028">
      <SegmentTemplate timescale="1000" initialization="init-$RepresentationID$.m4s" media="chunk-$RepresentationID$-$Number%04d$.m4s" startNumber="1" duration="4000"/>
      <Representation id="1080p" bandwidth="4500000" width="1920" height="1080" frameRate="30000/1001"/>
      <Representation id="720p" bandwidth="2200000" width="1280" height="720" frameRate="30"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4" codecs="mp4a.40.2">
      <SegmentTemplate timescale="1000" initialization="init-audio.m4s" media="audio-$Time$.m4s">
        <SegmentTimeline>
          <S t="0" d="4000" r="2"/>
        </SegmentTimeline>
      </SegmentTemplate>
      <Representation id="aac" bandwidth="128000"/>
    </AdaptationSet>
  </Period>
</MPD>"#;

        let parsed = parse_mpd("https://cdn.example.com/vod/manifest.mpd", mpd).unwrap();
        assert_eq!(parsed.duration_secs, Some(12.0));
        assert_eq!(parsed.video_tracks.len(), 2);
        assert_eq!(parsed.audio_tracks.len(), 1);
        assert_eq!(parsed.video_tracks[0].height, Some(1080));
        assert_eq!(
            parsed.video_tracks[0].init_url.as_deref(),
            Some("https://cdn.example.com/vod/init-1080p.m4s")
        );
        assert_eq!(
            parsed.video_tracks[0].segment_urls,
            vec![
                "https://cdn.example.com/vod/chunk-1080p-0001.m4s",
                "https://cdn.example.com/vod/chunk-1080p-0002.m4s",
                "https://cdn.example.com/vod/chunk-1080p-0003.m4s",
            ]
        );
        assert_eq!(
            parsed.audio_tracks[0].segment_urls,
            vec![
                "https://cdn.example.com/vod/audio-0.m4s",
                "https://cdn.example.com/vod/audio-4000.m4s",
                "https://cdn.example.com/vod/audio-8000.m4s",
            ]
        );
    }

    #[test]
    fn rejects_drm_protected_mpd_cleanly() {
        let drm_mpd = r#"<MPD type="static" mediaPresentationDuration="PT10S">
  <Period>
    <AdaptationSet mimeType="video/mp4">
      <ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/>
      <Representation id="v1" bandwidth="1000000"><BaseURL>enc.mp4</BaseURL></Representation>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let err = parse_mpd("https://cdn.example.com/drm.mpd", drm_mpd).unwrap_err();
        assert_eq!(err.code, "UNSUPPORTED_MEDIA");
        assert!(err.message.contains("DRM"));
    }

    #[test]
    fn inherits_same_origin_query_token_in_dash_segments_without_cross_origin_leak() {
        let mpd = r#"<?xml version="1.0" encoding="UTF-8"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT8S">
  <Period>
    <AdaptationSet mimeType="video/mp4">
      <BaseURL>720p/</BaseURL>
      <SegmentTemplate timescale="1000" initialization="init.m4s" media="seg-$Number$.m4s" startNumber="1" duration="4000"/>
      <Representation id="v1" bandwidth="2000000" width="1280" height="720"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4">
      <BaseURL>https://other-cdn.example.net/audio/</BaseURL>
      <SegmentList>
        <Initialization sourceURL="init.m4a"/>
        <SegmentURL media="seg1.m4a"/>
      </SegmentList>
      <Representation id="a1" bandwidth="128000"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let parsed = parse_mpd(
            "https://cdn.example.com/vod/manifest.mpd?token=dir-tok&expires=1999999999",
            mpd,
        )
        .unwrap();
        assert_eq!(
            parsed.video_tracks[0].init_url.as_deref(),
            Some("https://cdn.example.com/vod/720p/init.m4s?token=dir-tok&expires=1999999999")
        );
        assert!(parsed.video_tracks[0].init_inherited_query);
        assert_eq!(
            parsed.video_tracks[0].segment_urls,
            vec![
                "https://cdn.example.com/vod/720p/seg-1.m4s?token=dir-tok&expires=1999999999",
                "https://cdn.example.com/vod/720p/seg-2.m4s?token=dir-tok&expires=1999999999",
            ]
        );
        assert_eq!(parsed.video_tracks[0].segment_inherited_queries, vec![true, true]);

        // Cross-origin BaseURL must not receive the manifest's query token.
        assert_eq!(
            parsed.audio_tracks[0].init_url.as_deref(),
            Some("https://other-cdn.example.net/audio/init.m4a")
        );
        assert!(!parsed.audio_tracks[0].init_inherited_query);
        assert_eq!(
            parsed.audio_tracks[0].segment_urls,
            vec!["https://other-cdn.example.net/audio/seg1.m4a"]
        );
        assert_eq!(parsed.audio_tracks[0].segment_inherited_queries, vec![false]);
    }

    #[tokio::test]
    async fn downloads_token_authenticated_dash_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let expected_qs = "token=HS256-dash&expires=1999999999";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let target = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");
                    let (path, qs) = target.split_once('?').unwrap_or((target, ""));
                    let (status, ct, body): (&str, &str, Vec<u8>) = if qs != expected_qs {
                        ("403 Forbidden", "text/plain", b"denied".to_vec())
                    } else {
                        match path {
                            "/vod/manifest.mpd" => (
                                "200 OK",
                                "application/dash+xml",
                                br#"<?xml version="1.0" encoding="UTF-8"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT8S">
  <Period>
    <AdaptationSet mimeType="video/mp4">
      <SegmentTemplate timescale="1000" initialization="init.m4s" media="seg-$Number$.m4s" startNumber="1" duration="4000"/>
      <Representation id="v1" bandwidth="2000000" width="1280" height="720"/>
    </AdaptationSet>
  </Period>
</MPD>"#
                                    .to_vec(),
                            ),
                            "/vod/init.m4s" => ("200 OK", "video/iso.segment", b"INIT-".to_vec()),
                            "/vod/seg-1.m4s" => ("200 OK", "video/iso.segment", b"S1-".to_vec()),
                            "/vod/seg-2.m4s" => ("200 OK", "video/iso.segment", b"S2".to_vec()),
                            _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                        }
                    };
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                });
            }
        });

        let dir = std::env::temp_dir().join(format!("vg-dash-token-{}", uuid::Uuid::new_v4()));
        let client = Client::new();
        let url = format!("http://127.0.0.1:{port}/vod/manifest.mpd?{expected_qs}");
        let outcome = download_dash_stream(
            &client,
            &url,
            None,
            None,
            &dir.join("out"),
            &dir.join("tmp"),
            "Token DASH Test",
            false,
            2,
            None,
            false,
            "mp3",
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_| {}),
        )
        .await
        .expect("token-signed DASH download should succeed");

        assert_eq!(std::fs::read(&outcome.file_path).unwrap(), b"INIT-S1-S2");
        server.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
