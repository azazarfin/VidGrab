//! Discovers bundled/managed/system media sidecars (`yt-dlp`, `ffmpeg`, `ffprobe`, `python`, and JS runtime `qjs`/`node`/`bun`/`deno`).

use serde::Serialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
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
    pub python: Option<PathBuf>,
    pub ytdlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    pub quickjs: Option<PathBuf>,
    pub deno: Option<PathBuf>,
    /// Best available JavaScript runtime for yt-dlp (`("quickjs" | "deno" | "node" | "bun", path)`).
    pub js_runtime: Option<(String, PathBuf)>,
    pub tool_env: HashMap<String, String>,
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

/// Optional subprocess environment overrides (used on Android to configure embedded
/// `PYTHONHOME`, `LD_LIBRARY_PATH`, `SSL_CERT_FILE`, `HOME`, `TMPDIR`, and `XDG_CACHE_HOME`).
pub fn configured_tool_env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    for (src_var, dst_var) in [
        ("VIDGRAB_PYTHONHOME", "PYTHONHOME"),
        ("VIDGRAB_TOOL_LD_LIBRARY_PATH", "LD_LIBRARY_PATH"),
        ("VIDGRAB_SSL_CERT_FILE", "SSL_CERT_FILE"),
        ("VIDGRAB_TOOL_HOME", "HOME"),
        ("VIDGRAB_TOOL_TMPDIR", "TMPDIR"),
        ("VIDGRAB_TOOL_XDG_CACHE_HOME", "XDG_CACHE_HOME"),
    ] {
        if let Ok(val) = std::env::var(src_var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                env.insert(dst_var.to_owned(), trimmed.to_owned());
            }
        }
    }
    env
}

pub fn apply_process_tool_env(cmd: &mut tokio::process::Command) {
    for (k, v) in configured_tool_env() {
        cmd.env(k, v);
    }
}

pub fn apply_std_tool_env(cmd: &mut Command) {
    for (k, v) in configured_tool_env() {
        cmd.env(k, v);
    }
}

/// Returns true if `path` begins with native executable magic bytes (ELF, PE, or Mach-O).
/// Pure-Python `yt-dlp` zipapps start with `#!` or `PK` and return false.
pub fn is_native_executable(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return true;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return true;
    }
    magic == [0x7f, b'E', b'L', b'F']
        || (magic[0] == b'M' && magic[1] == b'Z')
        || matches!(
            magic,
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
        )
}

pub fn configured_python_bin(extra_dirs: &[PathBuf]) -> Option<PathBuf> {
    if let Ok(val) = std::env::var("VIDGRAB_PYTHON_BIN") {
        let p = PathBuf::from(val.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    if cfg!(target_os = "android") {
        for candidate_name in ["libpython.so", "python3", "python"] {
            if let Some(p) = find_binary_exact(candidate_name, extra_dirs) {
                return Some(p);
            }
        }
    }
    None
}

fn find_binary_exact(filename: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in search_dirs {
        let candidate = dir.join(filename);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_binary(base: &str, search_dirs: &[PathBuf]) -> Option<PathBuf> {
    let filename = bin_name(base);
    if let Some(found) = find_binary_exact(&filename, search_dirs) {
        return Some(found);
    }
    // Android APK nativeLibraryDir packages executables as `lib<name>.so` for SELinux W^X compliance.
    if cfg!(target_os = "android") {
        let android_so = match base {
            "ffmpeg" => Some("libffmpeg.so"),
            "ffprobe" => Some("libffprobe.so"),
            "qjs" => Some("libqjs.so"),
            "python" | "python3" => Some("libpython.so"),
            _ => None,
        };
        if let Some(so_name) = android_so {
            if let Some(found) = find_binary_exact(so_name, search_dirs) {
                return Some(found);
            }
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

fn probe_version(path: &Path, args: &[&str], python: Option<&Path>) -> Option<String> {
    let mut cmd = if let Some(py) = python {
        if !is_native_executable(path) {
            let mut c = Command::new(py);
            c.arg(path);
            c
        } else {
            Command::new(path)
        }
    } else {
        Command::new(path)
    };
    apply_std_tool_env(&mut cmd);
    let output = cmd.args(args).output().ok()?;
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
    /// Build a `tokio::process::Command` for `yt-dlp`, automatically invoking it through
    /// the embedded Python runtime when `ytdlp` is a pure-Python zipapp (e.g. on Android).
    pub fn build_ytdlp_command(&self, ytdlp: &Path) -> tokio::process::Command {
        if let Some(ref py) = self.python {
            if !is_native_executable(ytdlp) {
                let mut cmd = tokio::process::Command::new(py);
                cmd.arg(ytdlp);
                return cmd;
            }
        }
        tokio::process::Command::new(ytdlp)
    }

    /// Configure `--js-runtimes`, `--ffmpeg-location`, managed tool `PATH`, and platform env
    /// (`PYTHONHOME`, `LD_LIBRARY_PATH`, `SSL_CERT_FILE`, etc.) for a `yt-dlp` command.
    pub fn apply_ytdlp_runtime_env(&self, cmd: &mut tokio::process::Command) {
        if let Some((ref kind, ref path)) = self.js_runtime {
            cmd.args(["--js-runtimes", &format!("{kind}:{}", path.display())]);
        }
        if let Some(ff_dir) = self.ffmpeg.as_deref().and_then(Path::parent) {
            cmd.arg("--ffmpeg-location").arg(ff_dir);
        }
        let mut prepend_dirs: Vec<PathBuf> = Vec::new();
        for path in [
            self.python.as_deref(),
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
        for (k, v) in &self.tool_env {
            cmd.env(k, v);
        }
        apply_process_tool_env(cmd);
    }

    pub fn discover(extra_dirs: &[PathBuf]) -> Self {
        let mut tools = Self::default();
        tools.tool_env = configured_tool_env();
        tools.versions.insert(
            "engine".to_owned(),
            format!("vidgrab-rust-{}", env!("CARGO_PKG_VERSION")),
        );

        tools.python = configured_python_bin(extra_dirs);
        if let Some(ref py_path) = tools.python {
            let py_ver = probe_version(py_path, &["--version"], None);
            if let Some(ref v) = py_ver {
                tools.versions.insert("python".to_owned(), v.clone());
            }
            tools.checks.push(ComponentCheck {
                name: "python".to_owned(),
                available: true,
                version: py_ver.or_else(|| Some("bundled".to_owned())),
                error: None,
            });
        }

        let specs: [(&str, &[&str]); 3] = [
            ("yt-dlp", &["--version"]),
            ("ffmpeg", &["-version"]),
            ("ffprobe", &["-version"]),
        ];

        for (name, args) in specs {
            if let Some(path) = find_binary(name, extra_dirs) {
                let py = if name == "yt-dlp" {
                    tools.python.as_deref()
                } else {
                    None
                };
                let version = probe_version(&path, args, py);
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
        // prefer bundled/managed QuickJS-ng (`qjs` / Android `libqjs.so`, ~1.2-1.5 MB), then system `node`, `bun`, or `deno`.
        if let Some(path) = find_binary("qjs", extra_dirs) {
            let raw_ver = probe_version(&path, &["--version"], None)
                .or_else(|| probe_version(&path, &["--help"], None))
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
                let ver = probe_version(&path, args, None).unwrap_or_else(|| "installed".to_owned());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_native_vs_zipapp_executables() {
        let dir = std::env::temp_dir().join(format!("vg-comp-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let elf = dir.join("native-bin");
        let zipapp = dir.join("yt-dlp");
        std::fs::write(&elf, b"\x7fELF\x02\x01\x01\x00").unwrap();
        std::fs::write(&zipapp, b"#!/usr/bin/env python3\nPK\x03\x04").unwrap();

        assert!(is_native_executable(&elf));
        assert!(!is_native_executable(&zipapp));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
