//! Discovers bundled/managed/system media sidecars (`yt-dlp`, `ffmpeg`, `ffprobe`, and JS runtime `qjs`/`node`/`bun`/`deno`).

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
    pub quickjs: Option<PathBuf>,
    pub deno: Option<PathBuf>,
    /// Best available JavaScript runtime for yt-dlp (`("quickjs" | "deno" | "node" | "bun", path)`).
    pub js_runtime: Option<(String, PathBuf)>,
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
    // Check common user & Homebrew install locations (especially for GUI launches with minimal PATH).
    #[cfg(unix)]
    if let Some(home) = std::env::var_os("HOME") {
        let home_dir = PathBuf::from(home);
        for extra in [
            home_dir.join(".local/bin"),
            home_dir.join(".deno/bin"),
            home_dir.join(".bun/bin"),
        ] {
            let candidate = extra.join(&filename);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(target_os = "macos")]
    for sys_dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
        let candidate = Path::new(sys_dir).join(&filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    #[cfg(windows)]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let deno_bin = PathBuf::from(profile).join(".deno").join("bin").join(&filename);
        if deno_bin.is_file() {
            return Some(deno_bin);
        }
    }
    None
}

fn probe_version(path: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(path).args(args).output().ok()?;
    let combined = if !output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let first = combined.lines().next()?.trim();
    if first.is_empty() || (!output.status.success() && !first.contains("QuickJS")) {
        None
    } else {
        Some(first.chars().take(120).collect())
    }
}

impl MediaTools {
    /// Configure `--js-runtimes`, `--ffmpeg-location`, and managed tool `PATH` for a `yt-dlp` command.
    pub fn apply_ytdlp_runtime_env(&self, cmd: &mut tokio::process::Command) {
        if let Some((ref kind, ref path)) = self.js_runtime {
            cmd.args(["--js-runtimes", &format!("{kind}:{}", path.display())]);
        }
        if let Some(ff_dir) = self.ffmpeg.as_deref().and_then(Path::parent) {
            cmd.arg("--ffmpeg-location").arg(ff_dir);
        }
        let mut prepend_dirs: Vec<PathBuf> = Vec::new();
        for path in [
            self.ytdlp.as_deref(),
            self.ffmpeg.as_deref(),
            self.ffprobe.as_deref(),
            self.quickjs.as_deref(),
            self.deno.as_deref(),
            self.js_runtime.as_ref().map(|(_, p)| p.as_path()),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(dir) = path.parent() {
                let buf = dir.to_path_buf();
                if !prepend_dirs.contains(&buf) {
                    prepend_dirs.push(buf);
                }
            }
        }
        if !prepend_dirs.is_empty() {
            if let Some(existing) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&existing) {
                    if !prepend_dirs.contains(&dir) {
                        prepend_dirs.push(dir);
                    }
                }
            }
            if let Ok(joined) = std::env::join_paths(prepend_dirs) {
                cmd.env("PATH", joined);
            }
        }
    }

    pub fn discover(extra_dirs: &[PathBuf]) -> Self {
        let mut tools = Self::default();
        tools.versions.insert(
            "engine".to_owned(),
            format!("vidgrab-rust-{}", env!("CARGO_PKG_VERSION")),
        );

        let specs: [(&str, &[&str]); 3] = [
            ("yt-dlp", &["--version"]),
            ("ffmpeg", &["-version"]),
            ("ffprobe", &["-version"]),
        ];

        for (name, args) in specs {
            if let Some(path) = find_binary(name, extra_dirs) {
                let version = probe_version(&path, args);
                match name {
                    "yt-dlp" => tools.ytdlp = Some(path),
                    "ffmpeg" => tools.ffmpeg = Some(path),
                    "ffprobe" => tools.ffprobe = Some(path),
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
                        "On-demand: auto-installed on first YouTube/extractor download (direct, HLS & DASH work natively in Rust)".to_owned()
                    } else {
                        "On-demand: auto-installed when container remuxing or audio extraction is needed".to_owned()
                    }),
                });
            }
        }

        // Discover JavaScript runtime for yt-dlp (YouTube challenge solving):
        // prefer bundled/managed QuickJS-ng (`qjs`, ~1.5 MB), then system `node`, `bun`, or `deno`.
        if let Some(path) = find_binary("qjs", extra_dirs) {
            let raw_ver = probe_version(&path, &["--version"])
                .or_else(|| probe_version(&path, &["--help"]))
                .unwrap_or_else(|| "QuickJS-ng".to_owned());
            let version = if raw_ver.to_ascii_lowercase().contains("quickjs") {
                raw_ver
            } else {
                format!("QuickJS-ng {raw_ver}")
            };
            tools.quickjs = Some(path.clone());
            tools.js_runtime = Some(("quickjs".to_owned(), path));
            tools.versions.insert("js-runtime".to_owned(), version.clone());
            tools.checks.push(ComponentCheck {
                name: "js-runtime".to_owned(),
                available: true,
                version: Some(version),
                error: None,
            });
        } else {
            let fallback = [
                ("node", "node", &["--version"][..]),
                ("bun", "bun", &["--version"][..]),
                ("deno", "deno", &["--version"][..]),
            ]
            .into_iter()
            .find_map(|(kind, bin, args)| {
                let path = find_binary(bin, extra_dirs)?;
                let ver = probe_version(&path, args).unwrap_or_else(|| "installed".to_owned());
                Some((kind, path, ver))
            });
            if let Some((kind, path, ver)) = fallback {
                if kind == "deno" {
                    tools.deno = Some(path.clone());
                }
                let label = if ver.to_ascii_lowercase().starts_with(kind) {
                    ver
                } else {
                    format!("{kind} {ver}")
                };
                tools.js_runtime = Some((kind.to_owned(), path));
                tools.versions.insert("js-runtime".to_owned(), label.clone());
                tools.checks.push(ComponentCheck {
                    name: "js-runtime".to_owned(),
                    available: true,
                    version: Some(label),
                    error: None,
                });
            } else {
                tools.checks.push(ComponentCheck {
                    name: "js-runtime".to_owned(),
                    available: false,
                    version: None,
                    error: Some(
                        "On-demand: QuickJS-ng (~1.5 MB) auto-installs on first YouTube download".to_owned(),
                    ),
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
