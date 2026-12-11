//! Discovers optional CLI media sidecars (yt-dlp, ffmpeg, ffprobe, deno) across bundled dirs and PATH.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, Serialize)]
pub struct ComponentCheck {
    pub name: String,
    pub available: bool,
    pub version: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct MediaTools {
    pub ytdlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub deno: Option<PathBuf>,
    pub versions: HashMap<String, String>,
    pub checks: Vec<ComponentCheck>,
}

fn bin_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

fn find_binary(base: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let filename = bin_name(base);
    for dir in search_dirs {
        let candidate = dir.join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(&filename);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    // Check ~/.local/bin as a common user install location on Linux/macOS.
    #[cfg(unix)]
    if let Some(home) = std::env::var_os("HOME") {
        let local = PathBuf::from(home).join(".local/bin").join(&filename);
        if local.is_file() {
            return Some(local);
        }
    }
    None
}

fn probe_version(path: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(path).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let first = text.lines().next()?.trim();
    if first.is_empty() {
        None
    } else {
        Some(first.chars().take(120).collect())
    }
}

impl MediaTools {
    pub fn discover(extra_dirs: &[PathBuf]) -> Self {
        let mut tools = Self::default();
        tools.versions.insert(
            "engine".to_owned(),
            format!("vidgrab-rust-{}", env!("CARGO_PKG_VERSION")),
        );

        let specs: [(&str, &[&str]); 4] = [
            ("yt-dlp", &["--version"]),
            ("ffmpeg", &["-version"]),
            ("ffprobe", &["-version"]),
            ("deno", &["--version"]),
        ];

        for (name, args) in specs {
            if let Some(path) = find_binary(name, extra_dirs) {
                let version = probe_version(&path, args);
                match name {
                    "yt-dlp" => tools.ytdlp = Some(path),
                    "ffmpeg" => tools.ffmpeg = Some(path),
                    "ffprobe" => tools.ffprobe = Some(path),
                    "deno" => tools.deno = Some(path),
                    _ => {}
                }
                if let Some(ref v) = version {
                    tools.versions.insert(name.to_owned(), v.clone());
                }
                tools.checks.push(ComponentCheck {
                    name: name.to_owned(),
                    available: true,
                    version: version.or_else(|| Some("installed".to_owned())),
                    error: None,
                });
            } else {
                tools.checks.push(ComponentCheck {
                    name: name.to_owned(),
                    available: false,
                    version: None,
                    error: Some(if name == "yt-dlp" {
                        "Optional: install yt-dlp for YouTube/1800+ extractor sites (direct & HLS downloads work natively in Rust)".to_owned()
                    } else if name == "ffmpeg" {
                        "Optional: install ffmpeg for container remuxing and audio extraction".to_owned()
                    } else {
                        format!("{name} not found in sidecar directory or PATH")
                    }),
                });
            }
        }

        // Always include the native Rust engine itself as an available component.
        tools.checks.insert(
            0,
            ComponentCheck {
                name: "rust-engine".to_owned(),
                available: true,
                version: Some(format!("v{}", env!("CARGO_PKG_VERSION"))),
                error: None,
            },
        );

        tools
    }
}
