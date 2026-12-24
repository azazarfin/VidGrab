//! On-demand, SHA-256-verified installer and manager for media sidecar tools (`yt-dlp`, `ffmpeg`/`ffprobe`, `quickjs-ng`).
//! Keeps the base Pure-Rust VidGrab installer lightweight (~10–13 MB) while bundling tiny QuickJS-ng (~1.5 MB)
//! and automatically provisioning `yt-dlp` / `ffmpeg` on first use when a site requires them.

use crate::archive::{extract_tar_gz_file, extract_zip_selected};
use crate::components::MediaTools;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex as AsyncMutex;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MAX_SUMS_BYTES: u64 = 256 * 1024;
const MAX_YTDLP_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FFMPEG_BYTES: u64 = 256 * 1024 * 1024;
const MAX_QUICKJS_BYTES: u64 = 32 * 1024 * 1024;

// Pinned SHA-256-verified FFmpeg releases matching packaging/components.lock.json
// and packaging/windows.components.lock.json.
const LINUX_X64_FFMPEG_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-07-31-14-10/ffmpeg-n7.1.5-12-g1fdbca85aa-linux64-gpl-7.1.tar.xz";
const LINUX_X64_FFMPEG_SHA256: &str = "c1e6caf48923dd8e6bc5e54d51ba70c321175b8162ae9c414c392990e72f0e79";

const LINUX_ARM64_FFMPEG_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-07-31-14-10/ffmpeg-n7.1.5-12-g1fdbca85aa-linuxarm64-gpl-7.1.tar.xz";
const LINUX_ARM64_FFMPEG_SHA256: &str = "a9a50c5782ef5e45306d58d1a9a819015b472d8da30ab6a77f15f571c861a71b";

const WINDOWS_X64_FFMPEG_URL: &str = "https://github.com/GyanD/codexffmpeg/releases/download/7.0.2/ffmpeg-7.0.2-essentials_build.zip";
const WINDOWS_X64_FFMPEG_SHA256: &str = "d5308d30872b2739cf53169df61faba8639d39a19b20b91e611c177ef676f64c";

// Pinned official QuickJS-ng v0.18.0 standalone binaries (MIT, ~1.2-2.4 MB, static-pie on Linux).
const LINUX_X64_QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-linux-x86_64";
const LINUX_X64_QJS_SHA256: &str = "85ded23b9fabe8c1644fc40a8d2bbdd71157affcbd807359c618cc717ee24d7d";

const LINUX_ARM64_QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-linux-aarch64";
const LINUX_ARM64_QJS_SHA256: &str = "2c005c7171424a598d31c53c8dc4a0ae2e4958eb6fbb37908c885a307c78187c";

const WINDOWS_X64_QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-windows-x86_64.exe";
const WINDOWS_X64_QJS_SHA256: &str = "ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7";

const MACOS_ARM64_QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-darwin-arm64";
const MACOS_ARM64_QJS_SHA256: &str = "91fe89916d3b0a6c01c4dc8382a99c3c1fd91ecfc214aa81ca051902bcce590d";

const MACOS_X64_QJS_URL: &str = "https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-darwin-x86_64";
const MACOS_X64_QJS_SHA256: &str = "fa2c5dc78095daff566b32fab995ced12927875253b84216b91b834af2ef2b74";

const YTDLP_RELEASE_BASE_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManagedToolInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub installed: bool,
    pub managed: bool,
    pub source: String,
    pub version: Option<String>,
    pub path: Option<String>,
    pub download_size_hint: String,
    pub license: String,
    pub supported_on_platform: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolsStatusSnapshot {
    pub tools_dir: String,
    pub platform: String,
    pub tools: Vec<ManagedToolInfo>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolProgressEvent {
    pub tool: String,
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub message: String,
}

fn bin_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_owned()
    }
}

pub fn managed_tools_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools")
}

fn current_platform_label() -> &'static str {
    if cfg!(all(target_os = "android", target_arch = "aarch64")) {
        "android-aarch64"
    } else if cfg!(all(target_os = "android", target_arch = "x86_64")) {
        "android-x86_64"
    } else if cfg!(target_os = "android") {
        "android-arm"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "linux-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "linux-aarch64"
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        "windows-x64"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "macos-arm64"
    } else if cfg!(target_os = "macos") {
        "macos-x64"
    } else {
        "other"
    }
}

fn ytdlp_asset_name() -> Option<&'static str> {
    if cfg!(target_os = "android") {
        // Pure-Python zipapp executed via bundled `libpython.so` (Android SELinux W^X compliant).
        Some("yt-dlp")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("yt-dlp_linux")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("yt-dlp_linux_aarch64")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("yt-dlp.exe")
    } else if cfg!(target_os = "macos") {
        Some("yt-dlp_macos")
    } else {
        None
    }
}

fn ffmpeg_pin() -> Option<(&'static str, &'static str, &'static str)> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some((LINUX_X64_FFMPEG_URL, LINUX_X64_FFMPEG_SHA256, "tar.xz"))
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some((LINUX_ARM64_FFMPEG_URL, LINUX_ARM64_FFMPEG_SHA256, "tar.xz"))
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some((WINDOWS_X64_FFMPEG_URL, WINDOWS_X64_FFMPEG_SHA256, "zip"))
    } else {
        None
    }
}

fn quickjs_pin() -> Option<(&'static str, &'static str)> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some((LINUX_X64_QJS_URL, LINUX_X64_QJS_SHA256))
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some((LINUX_ARM64_QJS_URL, LINUX_ARM64_QJS_SHA256))
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some((WINDOWS_X64_QJS_URL, WINDOWS_X64_QJS_SHA256))
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some((MACOS_ARM64_QJS_URL, MACOS_ARM64_QJS_SHA256))
    } else if cfg!(target_os = "macos") {
        Some((MACOS_X64_QJS_URL, MACOS_X64_QJS_SHA256))
    } else {
        None
    }
}

fn allow_test_urls() -> bool {
    std::env::var_os("VIDGRAB_ALLOW_TEST_TOOL_URLS").as_deref() == Some(OsStr::new("1"))
}

fn validate_tool_url(url: &str) -> Result<(), String> {
    if url.len() > 2048 || url.chars().any(char::is_control) {
        return Err("Invalid tool download URL".to_owned());
    }
    if url.starts_with("https://") {
        return Ok(());
    }
    if allow_test_urls() && url.starts_with("http://127.0.0.1:") {
        return Ok(());
    }
    Err("Optional tool downloads require HTTPS".to_owned())
}

fn ensure_private_dir(path: &Path) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.is_symlink() || !meta.is_dir() {
            return Err(format!("Refused non-directory or symlink path: {}", path.display()));
        }
        return Ok(());
    }
    fs::create_dir_all(path).map_err(|e| format!("Failed creating directory {}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn probe_tool_version(path: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = if !crate::components::is_native_executable(path) {
        if let Some(py) = crate::components::configured_python_bin(&[]) {
            let mut c = Command::new(py);
            c.arg(path);
            c
        } else {
            Command::new(path)
        }
    } else {
        Command::new(path)
    };
    crate::components::apply_std_tool_env(&mut cmd);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let output = cmd.args(args).output().ok()?;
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

pub fn inspect_tools(data_dir: &Path, extra_bundled_dirs: &[PathBuf]) -> ToolsStatusSnapshot {
    let tools_dir = managed_tools_dir(data_dir);
    let mut search_dirs = vec![tools_dir.clone()];
    for d in extra_bundled_dirs {
        if !search_dirs.contains(d) {
            search_dirs.push(d.clone());
        }
    }
    let discovered = MediaTools::discover(&search_dirs);

    let classify = |found: Option<&PathBuf>| -> (bool, bool, String) {
        match found {
            Some(path) if path.starts_with(&tools_dir) => (true, true, "managed".to_owned()),
            Some(path) if extra_bundled_dirs.iter().any(|d| path.starts_with(d)) => {
                (true, false, "bundled".to_owned())
            }
            Some(_) => (true, false, "system".to_owned()),
            None => (false, false, "missing".to_owned()),
        }
    };

    let (yt_installed, yt_managed, yt_source) = classify(discovered.ytdlp.as_ref());
    let (ff_installed, ff_managed, ff_source) = classify(discovered.ffmpeg.as_ref());
    let js_path = discovered.js_runtime.as_ref().map(|(_, p)| p);
    let (js_installed, js_managed, js_source) = classify(js_path);

    ToolsStatusSnapshot {
        tools_dir: tools_dir.to_string_lossy().into_owned(),
        platform: current_platform_label().to_owned(),
        tools: vec![
            ManagedToolInfo {
                id: "yt-dlp".to_owned(),
                name: "yt-dlp".to_owned(),
                description: "Unlocks YouTube and 1,800+ video sites (direct, HLS & DASH streams already run natively in Rust; auto-installs on first use)".to_owned(),
                installed: yt_installed,
                managed: yt_managed,
                source: yt_source,
                version: discovered.versions.get("yt-dlp").cloned(),
                path: discovered.ytdlp.map(|p| p.to_string_lossy().into_owned()),
                download_size_hint: if cfg!(target_os = "android") {
                    "~3 MB".to_owned()
                } else {
                    "~30 MB".to_owned()
                },
                license: "The Unlicense".to_owned(),
                supported_on_platform: ytdlp_asset_name().is_some(),
            },
            ManagedToolInfo {
                id: "ffmpeg".to_owned(),
                name: "FFmpeg & ffprobe".to_owned(),
                description: "Unlocks MP4/MKV container remuxing, separate audio+video merging, and MP3/AAC extraction (auto-installs when needed)".to_owned(),
                installed: ff_installed,
                managed: ff_managed,
                source: ff_source,
                version: discovered.versions.get("ffmpeg").cloned(),
                path: discovered.ffmpeg.map(|p| p.to_string_lossy().into_owned()),
                download_size_hint: if cfg!(target_os = "android") {
                    "Bundled".to_owned()
                } else {
                    "~85 MB".to_owned()
                },
                license: "GPL-3.0".to_owned(),
                supported_on_platform: ffmpeg_pin().is_some(),
            },
            ManagedToolInfo {
                id: "quickjs".to_owned(),
                name: "QuickJS-ng (JS engine)".to_owned(),
                description: "Tiny built-in JavaScript engine used by yt-dlp to solve YouTube player challenges (no Deno or Node.js required)".to_owned(),
                installed: js_installed,
                managed: js_managed,
                source: js_source,
                version: discovered.versions.get("js-runtime").cloned(),
                path: discovered.js_runtime.map(|(_, p)| p.to_string_lossy().into_owned()),
                download_size_hint: if cfg!(target_os = "android") {
                    "Bundled".to_owned()
                } else {
                    "~2 MB".to_owned()
                },
                license: "MIT".to_owned(),
                supported_on_platform: quickjs_pin().is_some(),
            },
        ],
    }
}

pub fn parse_sha256_sums(contents: &str, asset_name: &str) -> Option<String> {
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(raw_file) = parts.next() else { continue };
        let file = raw_file.trim_start_matches('*').trim_start_matches("./");
        if file == asset_name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

async fn download_verified_file<F>(
    client: &reqwest::Client,
    tool_id: &str,
    url: &str,
    dest: &Path,
    max_bytes: u64,
    expected_sha256: Option<&str>,
    on_progress: &mut F,
) -> Result<String, String>
where
    F: FnMut(ToolProgressEvent),
{
    validate_tool_url(url)?;
    on_progress(ToolProgressEvent {
        tool: tool_id.to_owned(),
        stage: "downloading".to_owned(),
        downloaded_bytes: 0,
        total_bytes: None,
        message: format!("Downloading {tool_id}…"),
    });

    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Failed connecting to download server: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download server returned HTTP {}", resp.status().as_u16()));
    }
    let total = resp.content_length();
    if let Some(len) = total {
        if len > max_bytes {
            return Err(format!("Remote file exceeds maximum permitted size ({len} > {max_bytes})"));
        }
    }

    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| format!("Failed creating staging file: {e}"))?;
    let mut hasher = Sha256::new();
    let mut stream = resp.bytes_stream();
    let mut written: u64 = 0;
    let mut last_emit = Instant::now();

    while let Some(chunk) = stream.next().await {
        let data = chunk.map_err(|e| format!("Download interrupted: {e}"))?;
        written = written.saturating_add(data.len() as u64);
        if written > max_bytes {
            let _ = tokio::fs::remove_file(dest).await;
            return Err("Download exceeded maximum permitted byte limit".to_owned());
        }
        hasher.update(&data);
        file.write_all(&data)
            .await
            .map_err(|e| format!("Failed writing staged file: {e}"))?;
        if last_emit.elapsed() >= Duration::from_millis(150) {
            last_emit = Instant::now();
            on_progress(ToolProgressEvent {
                tool: tool_id.to_owned(),
                stage: "downloading".to_owned(),
                downloaded_bytes: written,
                total_bytes: total,
                message: format!("Downloading {tool_id}…"),
            });
        }
    }
    file.flush()
        .await
        .map_err(|e| format!("Failed flushing staged file: {e}"))?;
    drop(file);

    let actual_sha = format!("{:x}", hasher.finalize());
    on_progress(ToolProgressEvent {
        tool: tool_id.to_owned(),
        stage: "verifying".to_owned(),
        downloaded_bytes: written,
        total_bytes: total.or(Some(written)),
        message: format!("Verifying {tool_id} SHA-256 checksum…"),
    });

    if let Some(expected) = expected_sha256 {
        if actual_sha != expected.to_ascii_lowercase() {
            let _ = fs::remove_file(dest);
            return Err(format!(
                "SHA-256 verification failed for {tool_id} (expected {expected}, got {actual_sha})"
            ));
        }
    }
    Ok(actual_sha)
}

fn build_tool_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("VidGrab/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .map_err(|e| format!("Failed building HTTPS client: {e}"))
}

fn find_unique_regular_file(root: &Path, candidates: &[&str]) -> Result<PathBuf, String> {
    let mut stack = vec![root.to_path_buf()];
    let mut matches = Vec::new();
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("Failed scanning extracted dir: {e}"))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Read dir error: {e}"))?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| format!("Stat error: {e}"))?;
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if candidates.iter().any(|c| *c == name) {
                        matches.push(path);
                    }
                }
            }
        }
    }
    if matches.len() != 1 {
        return Err(format!(
            "Expected exactly one extracted file matching {:?}, found {}",
            candidates,
            matches.len()
        ));
    }
    Ok(matches.remove(0))
}

fn atomic_install_file(src: &Path, dst: &Path, executable: bool) -> Result<(), String> {
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if meta.is_symlink() {
            return Err(format!("Refused to overwrite symlinked destination: {}", dst.display()));
        }
    }
    #[cfg(unix)]
    {
        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(src, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("Failed setting permissions: {e}"))?;
    }
    #[cfg(not(unix))]
    let _ = executable;

    // Rename atomically when on same filesystem; copy+replace fallback for Windows replacement semantics.
    #[cfg(windows)]
    if dst.exists() {
        let _ = fs::remove_file(dst);
    }
    fs::rename(src, dst).map_err(|e| format!("Failed installing {}: {e}", dst.display()))?;
    Ok(())
}

pub async fn install_ytdlp<F>(data_dir: &Path, mut on_progress: F) -> Result<String, String>
where
    F: FnMut(ToolProgressEvent),
{
    let asset = ytdlp_asset_name()
        .ok_or_else(|| "Automatic yt-dlp install is not supported on this platform architecture".to_owned())?;
    let base_url = if allow_test_urls() {
        std::env::var("VIDGRAB_TEST_YTDLP_BASE_URL").unwrap_or_else(|_| YTDLP_RELEASE_BASE_URL.to_owned())
    } else {
        YTDLP_RELEASE_BASE_URL.to_owned()
    };
    let base_trimmed = base_url.trim_end_matches('/');
    let sums_url = format!("{base_trimmed}/SHA2-256SUMS");
    let asset_url = format!("{base_trimmed}/{asset}");
    validate_tool_url(&sums_url)?;
    validate_tool_url(&asset_url)?;

    let tools_dir = managed_tools_dir(data_dir);
    let staging_dir = tools_dir.join(format!(".staging-ytdlp-{}", uuid::Uuid::new_v4()));
    ensure_private_dir(&tools_dir)?;
    ensure_private_dir(&staging_dir)?;

    let client = build_tool_client()?;
    let result = async {
        on_progress(ToolProgressEvent {
            tool: "yt-dlp".to_owned(),
            stage: "resolving".to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            message: "Fetching official yt-dlp SHA-256 checksums…".to_owned(),
        });

        let sums_path = staging_dir.join("SHA2-256SUMS");
        download_verified_file(&client, "yt-dlp", &sums_url, &sums_path, MAX_SUMS_BYTES, None, &mut |_| {}).await?;
        let sums_text = fs::read_to_string(&sums_path)
            .map_err(|e| format!("Failed reading SHA2-256SUMS: {e}"))?;
        let expected_sha = parse_sha256_sums(&sums_text, asset)
            .ok_or_else(|| format!("Official SHA2-256SUMS did not list a valid digest for {asset}"))?;

        let bin_stage = staging_dir.join(bin_name("yt-dlp"));
        download_verified_file(
            &client,
            "yt-dlp",
            &asset_url,
            &bin_stage,
            MAX_YTDLP_BYTES,
            Some(&expected_sha),
            &mut on_progress,
        )
        .await?;

        let final_path = tools_dir.join(bin_name("yt-dlp"));
        atomic_install_file(&bin_stage, &final_path, true)?;

        let version = probe_tool_version(&final_path, &["--version"])
            .ok_or_else(|| "Installed yt-dlp failed its --version self-check".to_owned())?;

        on_progress(ToolProgressEvent {
            tool: "yt-dlp".to_owned(),
            stage: "ready".to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            message: format!("Installed yt-dlp {version}"),
        });
        Ok(version)
    }
    .await;

    let _ = fs::remove_dir_all(&staging_dir);
    result
}

pub async fn install_ffmpeg<F>(data_dir: &Path, mut on_progress: F) -> Result<String, String>
where
    F: FnMut(ToolProgressEvent),
{
    let (url, expected_sha, format) = if allow_test_urls()
        && std::env::var("VIDGRAB_TEST_FFMPEG_URL").is_ok()
    {
        (
            std::env::var("VIDGRAB_TEST_FFMPEG_URL").unwrap(),
            std::env::var("VIDGRAB_TEST_FFMPEG_SHA256").unwrap_or_default(),
            std::env::var("VIDGRAB_TEST_FFMPEG_FORMAT").unwrap_or_else(|_| "zip".to_owned()),
        )
    } else {
        let (u, s, f) = ffmpeg_pin().ok_or_else(|| {
            "Automatic FFmpeg install is pinned for Linux x86_64/ARM64 and Windows x64; install ffmpeg via your OS package manager (e.g. Homebrew on macOS).".to_owned()
        })?;
        (u.to_owned(), s.to_owned(), f.to_owned())
    };
    validate_tool_url(&url)?;
    if expected_sha.len() != 64 || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Missing valid pinned SHA-256 digest for FFmpeg".to_owned());
    }

    let tools_dir = managed_tools_dir(data_dir);
    let staging_dir = tools_dir.join(format!(".staging-ffmpeg-{}", uuid::Uuid::new_v4()));
    ensure_private_dir(&tools_dir)?;
    ensure_private_dir(&staging_dir)?;

    let client = build_tool_client()?;
    let result = async {
        let archive_path = staging_dir.join(format!("ffmpeg.{format}"));
        download_verified_file(
            &client,
            "ffmpeg",
            &url,
            &archive_path,
            MAX_FFMPEG_BYTES,
            Some(&expected_sha),
            &mut on_progress,
        )
        .await?;

        on_progress(ToolProgressEvent {
            tool: "ffmpeg".to_owned(),
            stage: "extracting".to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            message: "Extracting verified ffmpeg & ffprobe binaries…".to_owned(),
        });

        let extract_dir = staging_dir.join("extracted");
        ensure_private_dir(&extract_dir)?;
        let ff_name = bin_name("ffmpeg");
        let fp_name = bin_name("ffprobe");

        let (staged_ffmpeg, staged_ffprobe, staged_license) = match format.as_str() {
            "zip" => {
                let paths = extract_zip_selected(
                    &archive_path,
                    &extract_dir,
                    &[
                        (&[ff_name.as_str()], ff_name.as_str()),
                        (&[fp_name.as_str()], fp_name.as_str()),
                        (&["LICENSE", "LICENSE.txt", "GPLv3.txt"], "GPLv3.ffmpeg.txt"),
                    ],
                )?;
                (paths[0].clone(), paths[1].clone(), paths[2].clone())
            }
            "tar.gz" => {
                extract_tar_gz_file(&archive_path, &extract_dir)?;
                (
                    find_unique_regular_file(&extract_dir, &[ff_name.as_str()])?,
                    find_unique_regular_file(&extract_dir, &[fp_name.as_str()])?,
                    find_unique_regular_file(&extract_dir, &["LICENSE.txt", "LICENSE", "GPLv3.txt"])?,
                )
            }
            "tar.xz" => {
                let mut cmd = Command::new("tar");
                #[cfg(windows)]
                cmd.creation_flags(CREATE_NO_WINDOW);
                let out = cmd
                    .args(["--no-same-owner", "--no-same-permissions", "-xJf"])
                    .arg(&archive_path)
                    .arg("-C")
                    .arg(&extract_dir)
                    .output()
                    .map_err(|e| format!("Failed running tar to unpack .tar.xz (install tar/xz-utils): {e}"))?;
                if !out.status.success() {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    return Err(format!("tar failed unpacking FFmpeg archive: {}", stderr.trim()));
                }
                (
                    find_unique_regular_file(&extract_dir, &[ff_name.as_str()])?,
                    find_unique_regular_file(&extract_dir, &[fp_name.as_str()])?,
                    find_unique_regular_file(&extract_dir, &["LICENSE.txt", "LICENSE", "GPLv3.txt"])?,
                )
            }
            other => return Err(format!("Unsupported FFmpeg archive format '{other}'")),
        };

        let final_ffmpeg = tools_dir.join(&ff_name);
        let final_ffprobe = tools_dir.join(&fp_name);
        let final_license = tools_dir.join("GPLv3.ffmpeg.txt");

        atomic_install_file(&staged_ffmpeg, &final_ffmpeg, true)?;
        atomic_install_file(&staged_ffprobe, &final_ffprobe, true)?;
        atomic_install_file(&staged_license, &final_license, false)?;

        let version = probe_tool_version(&final_ffmpeg, &["-version"])
            .ok_or_else(|| "Installed ffmpeg failed its -version self-check".to_owned())?;

        on_progress(ToolProgressEvent {
            tool: "ffmpeg".to_owned(),
            stage: "ready".to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            message: format!("Installed {version}"),
        });
        Ok(version)
    }
    .await;

    let _ = fs::remove_dir_all(&staging_dir);
    result
}

pub async fn install_quickjs<F>(data_dir: &Path, mut on_progress: F) -> Result<String, String>
where
    F: FnMut(ToolProgressEvent),
{
    let (url, expected_sha) = if allow_test_urls()
        && std::env::var("VIDGRAB_TEST_QUICKJS_URL").is_ok()
    {
        (
            std::env::var("VIDGRAB_TEST_QUICKJS_URL").unwrap(),
            std::env::var("VIDGRAB_TEST_QUICKJS_SHA256").unwrap_or_default(),
        )
    } else {
        let (u, s) = quickjs_pin().ok_or_else(|| {
            "Automatic QuickJS-ng install is not supported on this platform architecture".to_owned()
        })?;
        (u.to_owned(), s.to_owned())
    };
    validate_tool_url(&url)?;
    if expected_sha.len() != 64 || !expected_sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Missing valid pinned SHA-256 digest for QuickJS-ng".to_owned());
    }

    let tools_dir = managed_tools_dir(data_dir);
    let staging_dir = tools_dir.join(format!(".staging-qjs-{}", uuid::Uuid::new_v4()));
    ensure_private_dir(&tools_dir)?;
    ensure_private_dir(&staging_dir)?;

    let client = build_tool_client()?;
    let result = async {
        let qjs_name = bin_name("qjs");
        let bin_stage = staging_dir.join(&qjs_name);
        download_verified_file(
            &client,
            "quickjs",
            &url,
            &bin_stage,
            MAX_QUICKJS_BYTES,
            Some(&expected_sha),
            &mut on_progress,
        )
        .await?;

        let final_path = tools_dir.join(&qjs_name);
        atomic_install_file(&bin_stage, &final_path, true)?;

        let version = probe_tool_version(&final_path, &["--version"])
            .ok_or_else(|| "Installed QuickJS-ng failed its --version self-check".to_owned())?;

        on_progress(ToolProgressEvent {
            tool: "quickjs".to_owned(),
            stage: "ready".to_owned(),
            downloaded_bytes: 0,
            total_bytes: None,
            message: format!("Installed {version}"),
        });
        Ok(version)
    }
    .await;

    let _ = fs::remove_dir_all(&staging_dir);
    result
}

fn auto_install_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

/// Concurrency-safe automatic installation of a managed tool (`"yt-dlp"`, `"ffmpeg"`, `"quickjs"`).
/// Re-checks disk under lock so concurrent probes/downloads never download the same binary twice.
pub async fn ensure_tool_installed(data_dir: &Path, extra_dirs: &[PathBuf], tool_id: &str) -> Result<bool, String> {
    let _guard = auto_install_lock().lock().await;
    let mut dirs = vec![managed_tools_dir(data_dir)];
    for d in extra_dirs {
        if !dirs.contains(d) {
            dirs.push(d.clone());
        }
    }
    let current = MediaTools::discover(&dirs);
    match tool_id {
        "yt-dlp" => {
            if current.ytdlp.is_some() {
                return Ok(false);
            }
            install_ytdlp(data_dir, |_| {}).await?;
            Ok(true)
        }
        "ffmpeg" => {
            if current.ffmpeg.is_some() {
                return Ok(false);
            }
            if ffmpeg_pin().is_none() && !(allow_test_urls() && std::env::var("VIDGRAB_TEST_FFMPEG_URL").is_ok()) {
                return Ok(false);
            }
            install_ffmpeg(data_dir, |_| {}).await?;
            Ok(true)
        }
        "quickjs" => {
            if current.js_runtime.is_some() {
                return Ok(false);
            }
            install_quickjs(data_dir, |_| {}).await?;
            Ok(true)
        }
        other => Err(format!("Unknown optional tool '{other}'")),
    }
}

pub fn remove_managed_tool(data_dir: &Path, tool_id: &str) -> Result<bool, String> {
    let tools_dir = managed_tools_dir(data_dir);
    let files: Vec<String> = match tool_id {
        "yt-dlp" => vec![bin_name("yt-dlp")],
        "ffmpeg" => vec![bin_name("ffmpeg"), bin_name("ffprobe"), "GPLv3.ffmpeg.txt".to_owned()],
        "quickjs" => vec![bin_name("qjs")],
        other => return Err(format!("Unknown optional tool '{other}'")),
    };
    let mut removed_any = false;
    for name in files {
        let target = tools_dir.join(&name);
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if meta.is_symlink() {
                return Err(format!("Refused to delete symlinked file {}", target.display()));
            }
            if meta.is_file() {
                fs::remove_file(&target).map_err(|e| format!("Failed removing {}: {e}", target.display()))?;
                removed_any = true;
            }
        }
    }
    Ok(removed_any)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::Write;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_official_sha256sums_format() {
        let sums = "\
1111111111111111111111111111111111111111111111111111111111111111  yt-dlp
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  yt-dlp_linux
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *yt-dlp.exe
";
        assert_eq!(
            parse_sha256_sums(sums, "yt-dlp_linux").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(
            parse_sha256_sums(sums, "yt-dlp.exe").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
        assert_eq!(parse_sha256_sums(sums, "missing"), None);
    }

    #[cfg(unix)]
    #[test]
    fn installs_verifies_and_removes_ytdlp_and_ffmpeg_offline() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let dir = std::env::temp_dir().join(format!("vg-toolmgr-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let ytdlp_script = b"#!/bin/sh\necho 2026.12.11\n".to_vec();
        let ytdlp_sha = format!("{:x}", Sha256::digest(&ytdlp_script));
        let asset = ytdlp_asset_name().unwrap();
        let sums_body = format!("{ytdlp_sha}  {asset}\n").into_bytes();

        let qjs_script = b"#!/bin/sh\necho 'QuickJS-ng version 0.18.0'\n".to_vec();
        let qjs_sha = format!("{:x}", Sha256::digest(&qjs_script));

        // Build a tar.gz with fake ffmpeg, ffprobe, and LICENSE.txt.
        let ff_script = b"#!/bin/sh\necho 'ffmpeg version n7.1.5-test'\n".to_vec();
        let fp_script = b"#!/bin/sh\necho 'ffprobe version n7.1.5-test'\n".to_vec();
        let lic_body = b"GNU GENERAL PUBLIC LICENSE Version 3\n".to_vec();

        let mut tar_raw = Vec::new();
        for (name, data) in [
            ("ffmpeg-test/bin/ffmpeg", ff_script.as_slice()),
            ("ffmpeg-test/bin/ffprobe", fp_script.as_slice()),
            ("ffmpeg-test/LICENSE.txt", lic_body.as_slice()),
        ] {
            let mut hdr = [0u8; 512];
            hdr[..name.len()].copy_from_slice(name.as_bytes());
            hdr[100..108].copy_from_slice(b"0000755\0");
            hdr[108..116].copy_from_slice(b"0000000\0");
            hdr[116..124].copy_from_slice(b"0000000\0");
            let sz = format!("{:011o}\0", data.len());
            hdr[124..136].copy_from_slice(sz.as_bytes());
            hdr[136..148].copy_from_slice(b"00000000000\0");
            hdr[156] = b'0';
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            for b in &mut hdr[148..156] {
                *b = b' ';
            }
            let sum: u64 = hdr.iter().map(|&b| b as u64).sum();
            hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
            tar_raw.extend_from_slice(&hdr);
            tar_raw.extend_from_slice(data);
            let pad = (512 - (data.len() % 512)) % 512;
            tar_raw.resize(tar_raw.len() + pad, 0);
        }
        tar_raw.resize(tar_raw.len() + 1024, 0);
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_raw).unwrap();
        let ffmpeg_tgz = gz.finish().unwrap();
        let ffmpeg_sha = format!("{:x}", Sha256::digest(&ffmpeg_tgz));

        rt.block_on(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let sums_clone = sums_body.clone();
            let yt_clone = ytdlp_script.clone();
            let ff_clone = ffmpeg_tgz.clone();
            let qjs_clone = qjs_script.clone();
            let asset_path = format!("/ytdlp/{asset}");

            let server = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else { break; };
                    let s = sums_clone.clone();
                    let y = yt_clone.clone();
                    let f = ff_clone.clone();
                    let q = qjs_clone.clone();
                    let ap = asset_path.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                        let body = if path == "/ytdlp/SHA2-256SUMS" {
                            Some(s.as_slice())
                        } else if path == ap {
                            Some(y.as_slice())
                        } else if path == "/ffmpeg.tar.gz" {
                            Some(f.as_slice())
                        } else if path == "/qjs" {
                            Some(q.as_slice())
                        } else {
                            None
                        };
                        if let Some(bytes) = body {
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                bytes.len()
                            );
                            let _ = stream.write_all(header.as_bytes()).await;
                            let _ = stream.write_all(bytes).await;
                        } else {
                            let _ = stream
                                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                                .await;
                        }
                    });
                }
            });

            std::env::set_var("VIDGRAB_ALLOW_TEST_TOOL_URLS", "1");
            std::env::set_var("VIDGRAB_TEST_YTDLP_BASE_URL", format!("http://127.0.0.1:{port}/ytdlp"));
            std::env::set_var("VIDGRAB_TEST_FFMPEG_URL", format!("http://127.0.0.1:{port}/ffmpeg.tar.gz"));
            std::env::set_var("VIDGRAB_TEST_FFMPEG_SHA256", &ffmpeg_sha);
            std::env::set_var("VIDGRAB_TEST_FFMPEG_FORMAT", "tar.gz");
            std::env::set_var("VIDGRAB_TEST_QUICKJS_URL", format!("http://127.0.0.1:{port}/qjs"));
            std::env::set_var("VIDGRAB_TEST_QUICKJS_SHA256", &qjs_sha);

            let yt_ver = install_ytdlp(&dir, |_| {}).await.expect("install yt-dlp");
            assert_eq!(yt_ver, "2026.12.11");

            let ff_ver = install_ffmpeg(&dir, |_| {}).await.expect("install ffmpeg");
            assert!(ff_ver.contains("n7.1.5-test"));

            let qjs_ver = install_quickjs(&dir, |_| {}).await.expect("install quickjs");
            assert!(qjs_ver.contains("QuickJS-ng"));

            let status = inspect_tools(&dir, &[]);
            assert_eq!(status.tools.len(), 3);
            assert!(status.tools.iter().all(|t| t.installed && t.managed && t.source == "managed"));

            // Bad SHA-256 must fail cleanly without replacing the good binary.
            std::env::set_var(
                "VIDGRAB_TEST_FFMPEG_SHA256",
                "0000000000000000000000000000000000000000000000000000000000000000",
            );
            assert!(install_ffmpeg(&dir, |_| {}).await.is_err());

            assert!(remove_managed_tool(&dir, "yt-dlp").unwrap());
            assert!(remove_managed_tool(&dir, "ffmpeg").unwrap());
            assert!(remove_managed_tool(&dir, "quickjs").unwrap());
            assert!(!managed_tools_dir(&dir).join("yt-dlp").exists());
            assert!(!managed_tools_dir(&dir).join("ffmpeg").exists());
            assert!(!managed_tools_dir(&dir).join("qjs").exists());

            std::env::remove_var("VIDGRAB_ALLOW_TEST_TOOL_URLS");
            std::env::remove_var("VIDGRAB_TEST_YTDLP_BASE_URL");
            std::env::remove_var("VIDGRAB_TEST_FFMPEG_URL");
            std::env::remove_var("VIDGRAB_TEST_FFMPEG_SHA256");
            std::env::remove_var("VIDGRAB_TEST_FFMPEG_FORMAT");
            std::env::remove_var("VIDGRAB_TEST_QUICKJS_URL");
            std::env::remove_var("VIDGRAB_TEST_QUICKJS_SHA256");
            server.abort();
        });

        let _ = fs::remove_dir_all(&dir);
    }
}
