//! Real 1-click browser extension installation across Linux, Windows, and macOS:
//! - Discovers packaged (`resources/extension/`) or repo extension assets, including the
//!   bundled CRX3 (`vidgrab-chromium-extension.crx` + `crx-info.json`), unpacked folders,
//!   and optional Mozilla-signed `.xpi`.
//! - Serves a tiny read-only loopback CRX3 update endpoint (`127.0.0.1:47891`) so native
//!   and Flatpak Chromium policies (`ExtensionSettings`) can install the bundled CRX3
//!   automatically without Chrome Web Store or Developer Mode.
//! - Uses graphical elevation (`pkexec` on Linux, UAC `RunAs` on Windows, Admin dialog on
//!   macOS) invoking `vidgrab-native-host --apply-extension-install <plan.json>` to write
//!   system policy & external extension descriptors cleanly (and uninstall them cleanly).
//! - Configures Flatpak sandbox bridges automatically via user-scoped `flatpak override`.
//! - Launches browsers with `--profile-directory=<profile>` so Chrome/Brave/Edge never get
//!   stuck on the "Who's using Chrome?" profile picker.

use super::*;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

pub const CHROME_UPDATE_URL: &str = "https://clients2.google.com/service/update2/crx";
pub const EDGE_UPDATE_URL: &str = "https://edge.microsoft.com/extensionwebstorebase/v1/crx";
pub const LOCAL_CRX_SERVER_PORT: u16 = 47891;
pub const LOCAL_CRX_UPDATE_URL: &str = "http://127.0.0.1:47891/updates.xml";
const FIREFOX_APP_GUID: &str = "{ec8030f7-c20a-464f-9b0e-13a3a9e97384}";
const VIDGRAB_POLICY_FILE: &str = "vidgrab-extension.json";

static CRX_SERVER_STARTED: OnceLock<bool> = OnceLock::new();

pub fn valid_chromium_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

pub fn chrome_store_id() -> Option<String> {
    let raw = option_env!("VIDGRAB_CHROME_STORE_ID")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("VIDGRAB_CHROME_STORE_ID").ok())?;
    valid_chromium_id(&raw)
}

pub fn edge_store_id() -> Option<String> {
    let raw = option_env!("VIDGRAB_EDGE_STORE_ID")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("VIDGRAB_EDGE_STORE_ID").ok())?;
    valid_chromium_id(&raw)
}

pub fn firefox_amo_url() -> Option<String> {
    let raw = option_env!("VIDGRAB_FIREFOX_AMO_URL")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("VIDGRAB_FIREFOX_AMO_URL").ok())?;
    let trimmed = raw.trim();
    if trimmed.starts_with("https://addons.mozilla.org/") && !trimmed.chars().any(char::is_control) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

#[derive(Clone, Debug, Deserialize)]
struct CrxInfo {
    extension_id: String,
    #[serde(default = "default_ext_version")]
    version: String,
}

fn default_ext_version() -> String {
    "1.0.0".to_owned()
}

#[derive(Clone, Debug, Serialize)]
pub struct ExtensionAssets {
    pub root: PathBuf,
    pub chromium_dir: PathBuf,
    pub firefox_dir: Option<PathBuf>,
    pub firefox_zip: Option<PathBuf>,
    pub firefox_signed_xpi: Option<PathBuf>,
    pub crx_path: Option<PathBuf>,
    pub crx_extension_id: Option<String>,
    pub crx_version: Option<String>,
    pub chrome_store_id: Option<String>,
    pub edge_store_id: Option<String>,
    pub firefox_amo_url: Option<String>,
}

impl ExtensionAssets {
    pub fn effective_chromium_id(&self, browser_id: &str) -> Option<String> {
        if browser_id == "edge" || browser_id == "edge_flatpak" {
            if let Some(id) = self.edge_store_id.clone() {
                return Some(id);
            }
        }
        self.chrome_store_id
            .clone()
            .or_else(|| self.crx_extension_id.clone())
    }
}

fn read_crx_info(dir: &Path) -> Option<(PathBuf, String, String)> {
    let crx = dir.join("vidgrab-chromium-extension.crx");
    let info_path = dir.join("crx-info.json");
    if !crx.is_file() || !info_path.is_file() {
        return None;
    }
    let bytes = fs::read(&info_path).ok()?;
    let info: CrxInfo = serde_json::from_slice(&bytes).ok()?;
    let ext_id = valid_chromium_id(&info.extension_id)?;
    let version = if info.version.trim().is_empty() || info.version.len() > 32 {
        "1.0.0".to_owned()
    } else {
        info.version.trim().to_owned()
    };
    Some((crx, ext_id, version))
}

/// Locate packaged (`resources/extension/`) or dev-repo extension assets.
pub fn locate_assets(app_path: &Path, engine_path: &Path) -> Option<ExtensionAssets> {
    let engine_resources = engine_path.parent().and_then(Path::parent);
    let app_dir = app_path.parent();
    let candidates = [
        engine_resources.map(|d| d.join("extension")),
        app_dir.map(|d| d.join("extension")),
        app_dir.and_then(Path::parent).map(|d| d.join("share/vidgrab/extension")),
        app_dir.and_then(Path::parent).map(|d| d.join("Resources/extension")),
        std::env::current_dir().ok().map(|d| d.join("extension")),
    ];

    for root in candidates.into_iter().flatten() {
        if !root.is_dir() {
            continue;
        }
        let canon = root.canonicalize().unwrap_or(root);
        let packaged_chromium = canon.join("chromium");
        if packaged_chromium.join("manifest.json").is_file() {
            let ff_dir = canon.join("firefox");
            let ff_zip = canon.join("vidgrab-firefox-extension.zip");
            let ff_xpi = canon.join("vidgrab-firefox-extension.xpi");
            let crx = read_crx_info(&canon);
            return Some(ExtensionAssets {
                root: canon,
                chromium_dir: packaged_chromium,
                firefox_dir: ff_dir.join("manifest.json").is_file().then_some(ff_dir),
                firefox_zip: ff_zip.is_file().then_some(ff_zip),
                firefox_signed_xpi: ff_xpi.is_file().then_some(ff_xpi),
                crx_path: crx.as_ref().map(|c| c.0.clone()),
                crx_extension_id: crx.as_ref().map(|c| c.1.clone()),
                crx_version: crx.as_ref().map(|c| c.2.clone()),
                chrome_store_id: chrome_store_id(),
                edge_store_id: edge_store_id(),
                firefox_amo_url: firefox_amo_url(),
            });
        }
        if canon.join("manifest.json").is_file() {
            let ff_xpi = canon.join("vidgrab-firefox-extension.xpi");
            let crx = read_crx_info(&canon);
            return Some(ExtensionAssets {
                root: canon.clone(),
                chromium_dir: canon,
                firefox_dir: None,
                firefox_zip: None,
                firefox_signed_xpi: ff_xpi.is_file().then_some(ff_xpi),
                crx_path: crx.as_ref().map(|c| c.0.clone()),
                crx_extension_id: crx.as_ref().map(|c| c.1.clone()),
                crx_version: crx.as_ref().map(|c| c.2.clone()),
                chrome_store_id: chrome_store_id(),
                edge_store_id: edge_store_id(),
                firefox_amo_url: firefox_amo_url(),
            });
        }
    }
    None
}

/// Start a tiny, read-only localhost HTTP server (`127.0.0.1:47891`) serving ONLY the
/// bundled public `updates.xml` and `vidgrab-chromium-extension.crx` so native and Flatpak
/// Chromium `ExtensionSettings` policies can install VidGrab automatically.
pub fn start_crx_update_server(assets: &ExtensionAssets) -> bool {
    let (Some(crx_path), Some(ext_id)) = (&assets.crx_path, &assets.crx_extension_id) else {
        return false;
    };
    let version = assets
        .crx_version
        .clone()
        .unwrap_or_else(|| "1.0.0".to_owned());
    let Ok(crx_bytes) = fs::read(crx_path) else {
        return false;
    };
    let ext_id = ext_id.clone();

    *CRX_SERVER_STARTED.get_or_init(|| {
        let Ok(listener) = TcpListener::bind(("127.0.0.1", LOCAL_CRX_SERVER_PORT)) else {
            return true; // Another VidGrab instance may already be serving on this port.
        };
        let xml = format!(
            "<?xml version='1.0' encoding='UTF-8'?>\n\
             <gupdate xmlns='http://www.google.com/update2/response' protocol='2.0'>\n  \
             <app appid='{ext_id}'>\n    \
             <updatecheck codebase='http://127.0.0.1:{LOCAL_CRX_SERVER_PORT}/vidgrab-chromium-extension.crx' version='{version}' />\n  \
             </app>\n\
             </gupdate>\n"
        );
        let xml_bytes = xml.into_bytes();
        let _ = std::thread::Builder::new()
            .name("vidgrab-crx-server".to_owned())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                    let mut reader = BufReader::new(&stream);
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let raw_path = parts.next().unwrap_or("");
                    let path = raw_path.split('?').next().unwrap_or("");
                    let mut writer = &stream;
                    let is_head = method == "HEAD";
                    if method != "GET" && !is_head {
                        let _ = writer.write_all(
                            b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        continue;
                    }
                    match path {
                        "/updates.xml" => {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                                xml_bytes.len()
                            );
                            let _ = writer.write_all(hdr.as_bytes());
                            if !is_head {
                                let _ = writer.write_all(&xml_bytes);
                            }
                        }
                        "/vidgrab-chromium-extension.crx" => {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/x-chrome-extension\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                                crx_bytes.len()
                            );
                            let _ = writer.write_all(hdr.as_bytes());
                            if !is_head {
                                let _ = writer.write_all(&crx_bytes);
                            }
                        }
                        "/health" => {
                            let _ = writer.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                            );
                        }
                        _ => {
                            let _ = writer.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                }
            });
        true
    })
}

pub fn browser_meta(browser_id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match browser_id {
        "chrome" => Some(("Google Chrome", "chromium", "chrome://extensions")),
        "chrome_flatpak" => Some(("Google Chrome (Flatpak)", "chromium", "chrome://extensions")),
        "brave" => Some(("Brave Browser", "chromium", "brave://extensions")),
        "brave_flatpak" => Some(("Brave Browser (Flatpak)", "chromium", "brave://extensions")),
        "edge" => Some(("Microsoft Edge", "chromium", "edge://extensions")),
        "edge_flatpak" => Some(("Microsoft Edge (Flatpak)", "chromium", "edge://extensions")),
        "vivaldi" => Some(("Vivaldi", "chromium", "vivaldi://extensions")),
        "vivaldi_flatpak" => Some(("Vivaldi (Flatpak)", "chromium", "vivaldi://extensions")),
        "chromium" => Some(("Chromium", "chromium", "chrome://extensions")),
        "chromium_flatpak" => Some(("Chromium (Flatpak)", "chromium", "chrome://extensions")),
        "opera" => Some(("Opera", "chromium", "opera://extensions")),
        "opera_flatpak" => Some(("Opera (Flatpak)", "chromium", "opera://extensions")),
        "opera_gx" => Some(("Opera GX", "chromium", "opera://extensions")),
        "thorium" => Some(("Thorium", "chromium", "chrome://extensions")),
        "ungoogled_chromium_flatpak" => Some(("Ungoogled Chromium (Flatpak)", "chromium", "chrome://extensions")),
        "arc" => Some(("Arc", "chromium", "arc://extensions")),
        "firefox" => Some(("Mozilla Firefox", "firefox", "about:debugging#/runtime/this-firefox")),
        "firefox_flatpak" => Some(("Firefox (Flatpak)", "firefox", "about:debugging#/runtime/this-firefox")),
        "zen" => Some(("Zen Browser", "firefox", "about:debugging#/runtime/this-firefox")),
        "zen_flatpak" => Some(("Zen Browser (Flatpak)", "firefox", "about:debugging#/runtime/this-firefox")),
        "librewolf" => Some(("LibreWolf", "firefox", "about:debugging#/runtime/this-firefox")),
        "librewolf_flatpak" => Some(("LibreWolf (Flatpak)", "firefox", "about:debugging#/runtime/this-firefox")),
        "floorp" => Some(("Floorp", "firefox", "about:debugging#/runtime/this-firefox")),
        "waterfox" => Some(("Waterfox", "firefox", "about:debugging#/runtime/this-firefox")),
        _ => None,
    }
}

pub fn flatpak_app_id(browser_id: &str) -> Option<&'static str> {
    match browser_id {
        "chrome_flatpak" => Some("com.google.Chrome"),
        "brave_flatpak" => Some("com.brave.Browser"),
        "vivaldi_flatpak" => Some("com.vivaldi.Vivaldi"),
        "edge_flatpak" => Some("com.microsoft.Edge"),
        "chromium_flatpak" => Some("org.chromium.Chromium"),
        "opera_flatpak" => Some("com.opera.Opera"),
        "ungoogled_chromium_flatpak" => Some("io.github.ungoogled_software.ungoogled_chromium"),
        "firefox_flatpak" => Some("org.mozilla.firefox"),
        "zen_flatpak" => Some("app.zen_browser.zen"),
        "librewolf_flatpak" => Some("io.gitlab.librewolf-community"),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn linux_policy_dir(browser_id: &str) -> Option<&'static Path> {
    match browser_id {
        "chrome" | "chrome_flatpak" => Some(Path::new("/etc/opt/chrome/policies/managed")),
        "brave" | "brave_flatpak" => Some(Path::new("/etc/brave/policies/managed")),
        "edge" | "edge_flatpak" => Some(Path::new("/etc/opt/edge/policies/managed")),
        "chromium" | "chromium_flatpak" | "ungoogled_chromium_flatpak" => {
            Some(Path::new("/etc/chromium/policies/managed"))
        }
        "vivaldi" | "vivaldi_flatpak" => Some(Path::new("/etc/vivaldi/policies/managed")),
        "opera" | "opera_flatpak" => Some(Path::new("/etc/opera/policies/managed")),
        "thorium" => Some(Path::new("/etc/chromium/policies/managed")),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn linux_external_ext_dirs(browser_id: &str) -> &'static [&'static str] {
    match browser_id {
        "chrome" => &["/usr/share/google-chrome/extensions", "/opt/google/chrome/extensions"],
        "brave" => &["/usr/share/brave-browser/extensions"],
        "edge" => &["/usr/share/microsoft-edge/extensions"],
        "chromium" => &["/usr/share/chromium/extensions"],
        "vivaldi" => &["/usr/share/vivaldi/extensions"],
        "opera" => &["/usr/share/opera/extensions"],
        "thorium" => &["/usr/share/thorium/extensions"],
        _ => &[],
    }
}

#[cfg(target_os = "linux")]
fn linux_firefox_policy_path(browser_id: &str) -> Option<&'static Path> {
    match browser_id {
        "firefox" | "firefox_flatpak" => Some(Path::new("/etc/firefox/policies/policies.json")),
        "librewolf" | "librewolf_flatpak" => Some(Path::new("/etc/librewolf/policies/policies.json")),
        _ => None,
    }
}

/// Check whether VidGrab's system-wide extension/policy registration is already present for a browser.
pub fn is_extension_installed(browser_id: &str, dirs: &UserDirs) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Some(policy_dir) = linux_policy_dir(browser_id) {
            if policy_dir.join(VIDGRAB_POLICY_FILE).is_file() {
                return true;
            }
        }
        if let Some(ff_policy) = linux_firefox_policy_path(browser_id) {
            if let Ok(raw) = fs::read(ff_policy) {
                if let Ok(val) = serde_json::from_slice::<Value>(&raw) {
                    if val
                        .pointer(&format!("/policies/ExtensionSettings/{}", firefox_id()))
                        .is_some()
                    {
                        return true;
                    }
                }
            }
        }
        if matches!(
            browser_id,
            "firefox" | "firefox_flatpak" | "zen" | "zen_flatpak" | "librewolf" | "librewolf_flatpak" | "floorp" | "waterfox"
        ) && firefox_sideload_path(dirs).is_file()
        {
            return true;
        }
        false
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (browser_id, dirs);
        if matches!(browser_id, "firefox" | "zen" | "librewolf" | "waterfox") {
            return firefox_sideload_path(dirs).is_file();
        }
        if let Some(id) = chrome_store_id().or_else(edge_store_id) {
            if let Some(p) = unix_external_extension_path(browser_id, &id, dirs) {
                if p.is_file() {
                    return true;
                }
            }
        }
        false
    }
    #[cfg(windows)]
    {
        if matches!(browser_id, "firefox" | "zen" | "librewolf" | "floorp" | "waterfox") {
            return firefox_sideload_path(dirs).is_file();
        }
        windows_is_chromium_policy_installed(browser_id)
    }
}

#[cfg(windows)]
fn windows_browser_policy_subkey(browser_id: &str) -> Option<&'static str> {
    match browser_id {
        "chrome" => Some(r"SOFTWARE\Policies\Google\Chrome"),
        "edge" => Some(r"SOFTWARE\Policies\Microsoft\Edge"),
        "brave" => Some(r"SOFTWARE\Policies\BraveSoftware\Brave"),
        "vivaldi" => Some(r"SOFTWARE\Policies\Vivaldi"),
        "chromium" => Some(r"SOFTWARE\Policies\Chromium"),
        "opera" | "opera_gx" => Some(r"SOFTWARE\Policies\Opera Software"),
        _ => None,
    }
}

#[cfg(windows)]
fn windows_browser_ext_subkey(browser_id: &str, ext_id: &str) -> Option<String> {
    match browser_id {
        "chrome" => Some(format!(r"Software\Google\Chrome\Extensions\{ext_id}")),
        "brave" => Some(format!(r"Software\BraveSoftware\Brave-Browser\Extensions\{ext_id}")),
        "edge" => Some(format!(r"Software\Microsoft\Edge\Extensions\{ext_id}")),
        "vivaldi" => Some(format!(r"Software\Vivaldi\Extensions\{ext_id}")),
        "opera" | "opera_gx" => Some(format!(r"Software\Opera Software\Extensions\{ext_id}")),
        _ => None,
    }
}

#[cfg(windows)]
fn windows_is_chromium_policy_installed(browser_id: &str) -> bool {
    use crate::windows::wide;
    use std::ffi::OsStr;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::*;

    let Some(subkey) = windows_browser_policy_subkey(browser_id) else {
        return false;
    };
    let Ok(key_wide) = wide(OsStr::new(subkey)) else {
        return false;
    };
    let Ok(val_wide) = wide(OsStr::new("ExtensionSettings")) else {
        return false;
    };
    let mut key = null_mut();
    let code = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            key_wide.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if code != 0 {
        return false;
    }
    let key = crate::windows::registry::Key(key);
    let mut kind = 0u32;
    let mut size = 0u32;
    let q = unsafe {
        RegQueryValueExW(
            key.0,
            val_wide.as_ptr(),
            null(),
            &mut kind,
            null_mut(),
            &mut size,
        )
    };
    if q != 0 || kind != REG_SZ || size == 0 || size > 65536 || size % 2 != 0 {
        return false;
    }
    let mut buf = vec![0u16; size as usize / 2];
    let q2 = unsafe {
        RegQueryValueExW(
            key.0,
            val_wide.as_ptr(),
            null(),
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if q2 != 0 {
        return false;
    }
    let text = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_owned();
    text.contains("127.0.0.1:47891") || chrome_store_id().is_some_and(|id| text.contains(&id))
        || edge_store_id().is_some_and(|id| text.contains(&id))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ElevatedInstallPlan {
    pub plan_version: u32,
    pub action: String, // "install" | "uninstall"
    pub browsers: Vec<String>,
    pub extension_id: String,
    pub extension_version: String,
    pub crx_source: Option<PathBuf>,
    pub update_url: String,
    pub chrome_store_id: Option<String>,
    pub edge_store_id: Option<String>,
    pub firefox_id: String,
    pub firefox_xpi_source: Option<PathBuf>,
    pub firefox_amo_url: Option<String>,
    pub result_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ElevatedApplyReport {
    pub applied_browsers: Vec<String>,
    pub skipped_browsers: Vec<String>,
    pub written_paths: Vec<String>,
    pub removed_paths: Vec<String>,
}

impl ElevatedInstallPlan {
    pub fn validate(&self) -> io::Result<()> {
        if self.plan_version != 1 {
            return Err(invalid_data("Unsupported extension installation plan version"));
        }
        if self.action != "install" && self.action != "uninstall" {
            return Err(invalid_data("Extension installation action must be install or uninstall"));
        }
        if self.browsers.is_empty() || self.browsers.len() > 32 {
            return Err(invalid_data("Select between 1 and 32 browsers"));
        }
        for id in &self.browsers {
            if browser_meta(id).is_none() {
                return Err(invalid_data(format!("Unsupported browser target '{id}'")));
            }
        }
        if valid_chromium_id(&self.extension_id).is_none() {
            return Err(invalid_data("Invalid Chromium extension identifier"));
        }
        if self.extension_version.trim().is_empty()
            || self.extension_version.len() > 32
            || !self
                .extension_version
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
        {
            return Err(invalid_data("Invalid extension version"));
        }
        if !(self.update_url.starts_with("http://127.0.0.1:")
            || self.update_url == CHROME_UPDATE_URL
            || self.update_url == EDGE_UPDATE_URL)
        {
            return Err(invalid_data("Refused untrusted extension update URL"));
        }
        if let Some(src) = &self.crx_source {
            let meta = fs::symlink_metadata(src)?;
            if meta.is_symlink() || !meta.is_file() {
                return Err(permission_denied("CRX source must be a regular file"));
            }
        }
        if let Some(src) = &self.firefox_xpi_source {
            let meta = fs::symlink_metadata(src)?;
            if meta.is_symlink() || !meta.is_file() {
                return Err(permission_denied("Firefox XPI source must be a regular file"));
            }
        }
        Ok(())
    }

    fn effective_id_and_url(&self, browser_id: &str) -> (String, String) {
        if matches!(browser_id, "edge" | "edge_flatpak") {
            if let Some(id) = self.edge_store_id.as_ref().and_then(|v| valid_chromium_id(v)) {
                return (id, EDGE_UPDATE_URL.to_owned());
            }
        }
        if let Some(id) = self.chrome_store_id.as_ref().and_then(|v| valid_chromium_id(v)) {
            return (id, CHROME_UPDATE_URL.to_owned());
        }
        (self.extension_id.clone(), self.update_url.clone())
    }
}

#[cfg(unix)]
fn write_world_readable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid_data("Missing destination parent directory"))?;
    check_directory(parent)?;
    DirBuilder::new().recursive(true).mode(0o755).create(parent)?;
    // Ensure parent dir is world-traversable (0755) so browsers running as user can read it.
    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o755));
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() || !meta.is_file() => {
            return Err(permission_denied("Destination must be a regular file"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    atomic_write(path, bytes, 0o644)?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    Ok(())
}

/// Apply an elevated system-level extension install/uninstall plan.
/// Invoked under `pkexec` (Linux), UAC `RunAs` (Windows), or macOS Admin privileges via
/// `vidgrab-native-host --apply-extension-install <plan.json>`.
pub fn apply_elevated_plan(plan: &ElevatedInstallPlan) -> io::Result<ElevatedApplyReport> {
    plan.validate()?;
    let report = apply_elevated_plan_os(plan)?;
    if let Some(result_path) = &plan.result_path {
        if let Ok(bytes) = json_bytes(&report) {
            let _ = fs::write(result_path, bytes);
        }
    }
    Ok(report)
}

#[cfg(target_os = "linux")]
fn apply_elevated_plan_os(plan: &ElevatedInstallPlan) -> io::Result<ElevatedApplyReport> {
    let mut report = ElevatedApplyReport::default();
    let system_crx_path = PathBuf::from("/usr/share/vidgrab/extension/vidgrab-chromium-extension.crx");
    let system_xpi_path = PathBuf::from("/usr/share/vidgrab/extension/vidgrab-firefox-extension.xpi");

    if plan.action == "install" {
        if let Some(crx_src) = &plan.crx_source {
            let bytes = fs::read(crx_src)?;
            write_world_readable(&system_crx_path, &bytes)?;
            report.written_paths.push(system_crx_path.to_string_lossy().into_owned());
        }
        if let Some(xpi_src) = &plan.firefox_xpi_source {
            let bytes = fs::read(xpi_src)?;
            write_world_readable(&system_xpi_path, &bytes)?;
            report.written_paths.push(system_xpi_path.to_string_lossy().into_owned());
        }
    }

    for browser_id in &plan.browsers {
        let Some((_, family, _)) = browser_meta(browser_id) else {
            continue;
        };
        if family == "chromium" {
            let (ext_id, update_url) = plan.effective_id_and_url(browser_id);
            let mut touched = false;
            if let Some(policy_dir) = linux_policy_dir(browser_id) {
                let policy_file = policy_dir.join(VIDGRAB_POLICY_FILE);
                if plan.action == "install" {
                    let payload = json!({
                        "ExtensionSettings": {
                            ext_id.clone(): {
                                "installation_mode": "normal_installed",
                                "update_url": update_url,
                            }
                        }
                    });
                    write_world_readable(&policy_file, &json_bytes(&payload)?)?;
                    report.written_paths.push(policy_file.to_string_lossy().into_owned());
                    touched = true;
                } else if policy_file.is_file() && !fs::symlink_metadata(&policy_file)?.is_symlink() {
                    fs::remove_file(&policy_file)?;
                    report.removed_paths.push(policy_file.to_string_lossy().into_owned());
                    touched = true;
                }
            }
            for ext_dir_str in linux_external_ext_dirs(browser_id) {
                let ext_dir = Path::new(ext_dir_str);
                // Only write /opt/google/chrome/extensions when /opt/google/chrome exists.
                if ext_dir_str.starts_with("/opt/") && !ext_dir.parent().is_some_and(Path::is_dir) {
                    continue;
                }
                let ext_file = ext_dir.join(format!("{ext_id}.json"));
                if plan.action == "install" {
                    let payload = if update_url == CHROME_UPDATE_URL || update_url == EDGE_UPDATE_URL {
                        json!({ "external_update_url": update_url })
                    } else if system_crx_path.is_file() {
                        json!({
                            "external_crx": system_crx_path.to_string_lossy(),
                            "external_version": plan.extension_version,
                        })
                    } else {
                        continue;
                    };
                    write_world_readable(&ext_file, &json_bytes(&payload)?)?;
                    report.written_paths.push(ext_file.to_string_lossy().into_owned());
                    touched = true;
                } else if ext_file.is_file() && !fs::symlink_metadata(&ext_file)?.is_symlink() {
                    fs::remove_file(&ext_file)?;
                    report.removed_paths.push(ext_file.to_string_lossy().into_owned());
                    touched = true;
                }
            }
            if touched {
                report.applied_browsers.push(browser_id.clone());
            } else {
                report.skipped_browsers.push(browser_id.clone());
            }
        } else if let Some(policy_file) = linux_firefox_policy_path(browser_id) {
            if plan.action == "install" {
                let install_url = if system_xpi_path.is_file() {
                    Some(format!("file://{}", system_xpi_path.to_string_lossy()))
                } else {
                    plan.firefox_amo_url.clone()
                };
                if let Some(url) = install_url {
                    let mut root: Value = if policy_file.is_file() {
                        serde_json::from_slice(&fs::read(policy_file)?).unwrap_or_else(|_| json!({}))
                    } else {
                        json!({})
                    };
                    if !root.is_object() {
                        root = json!({});
                    }
                    let policies = root
                        .as_object_mut()
                        .unwrap()
                        .entry("policies")
                        .or_insert_with(|| json!({}));
                    if !policies.is_object() {
                        *policies = json!({});
                    }
                    let settings = policies
                        .as_object_mut()
                        .unwrap()
                        .entry("ExtensionSettings")
                        .or_insert_with(|| json!({}));
                    if !settings.is_object() {
                        *settings = json!({});
                    }
                    settings.as_object_mut().unwrap().insert(
                        plan.firefox_id.clone(),
                        json!({
                            "installation_mode": "normal_installed",
                            "install_url": url,
                        }),
                    );
                    write_world_readable(policy_file, &json_bytes(&root)?)?;
                    report.written_paths.push(policy_file.to_string_lossy().into_owned());
                    report.applied_browsers.push(browser_id.clone());
                } else {
                    report.skipped_browsers.push(browser_id.clone());
                }
            } else if policy_file.is_file() {
                if let Ok(mut root) = serde_json::from_slice::<Value>(&fs::read(policy_file)?) {
                    if let Some(settings) = root
                        .pointer_mut("/policies/ExtensionSettings")
                        .and_then(Value::as_object_mut)
                    {
                        if settings.remove(&plan.firefox_id).is_some() {
                            write_world_readable(policy_file, &json_bytes(&root)?)?;
                            report.removed_paths.push(policy_file.to_string_lossy().into_owned());
                            report.applied_browsers.push(browser_id.clone());
                        }
                    }
                }
            }
        } else {
            report.skipped_browsers.push(browser_id.clone());
        }
    }

    Ok(report)
}

#[cfg(target_os = "macos")]
fn apply_elevated_plan_os(plan: &ElevatedInstallPlan) -> io::Result<ElevatedApplyReport> {
    let mut report = ElevatedApplyReport::default();
    let app_support = Path::new("/Library/Application Support");
    let system_crx = app_support.join("VidGrab/extension/vidgrab-chromium-extension.crx");
    if plan.action == "install" {
        if let Some(crx_src) = &plan.crx_source {
            write_world_readable(&system_crx, &fs::read(crx_src)?)?;
            report.written_paths.push(system_crx.to_string_lossy().into_owned());
        }
    }
    for browser_id in &plan.browsers {
        let Some((_, family, _)) = browser_meta(browser_id) else { continue; };
        if family != "chromium" {
            report.skipped_browsers.push(browser_id.clone());
            continue;
        }
        let dir = match browser_id.as_str() {
            "chrome" => app_support.join("Google/Chrome/External Extensions"),
            "brave" => app_support.join("BraveSoftware/Brave-Browser/External Extensions"),
            "edge" => app_support.join("Microsoft Edge/External Extensions"),
            "vivaldi" => app_support.join("Vivaldi/External Extensions"),
            "chromium" => app_support.join("Chromium/External Extensions"),
            _ => {
                report.skipped_browsers.push(browser_id.clone());
                continue;
            }
        };
        let (ext_id, update_url) = plan.effective_id_and_url(browser_id);
        let dest = dir.join(format!("{ext_id}.json"));
        if plan.action == "install" {
            let payload = json!({ "external_update_url": update_url });
            write_world_readable(&dest, &json_bytes(&payload)?)?;
            report.written_paths.push(dest.to_string_lossy().into_owned());
            report.applied_browsers.push(browser_id.clone());
        } else if dest.is_file() && !fs::symlink_metadata(&dest)?.is_symlink() {
            fs::remove_file(&dest)?;
            report.removed_paths.push(dest.to_string_lossy().into_owned());
            report.applied_browsers.push(browser_id.clone());
        }
    }
    Ok(report)
}

#[cfg(windows)]
fn apply_elevated_plan_os(plan: &ElevatedInstallPlan) -> io::Result<ElevatedApplyReport> {
    use crate::windows::{registry, wide};
    use std::ffi::OsStr;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::*;

    let mut report = ElevatedApplyReport::default();

    for browser_id in &plan.browsers {
        let Some((_, family, _)) = browser_meta(browser_id) else {
            continue;
        };
        if family == "chromium" {
            let (ext_id, update_url) = plan.effective_id_and_url(browser_id);
            let mut touched = false;
            if let Some(policy_subkey) = windows_browser_policy_subkey(browser_id) {
                let key_wide = wide(OsStr::new(policy_subkey))?;
                let val_wide = wide(OsStr::new("ExtensionSettings"))?;
                let mut key = null_mut();
                let open_rc = unsafe {
                    RegCreateKeyExW(
                        HKEY_LOCAL_MACHINE,
                        key_wide.as_ptr(),
                        0,
                        null(),
                        REG_OPTION_NON_VOLATILE,
                        KEY_READ | KEY_WRITE,
                        null(),
                        &mut key,
                        null_mut(),
                    )
                };
                if open_rc == 0 {
                    let key = registry::Key(key);
                    let mut existing = json!({});
                    let mut kind = 0u32;
                    let mut size = 0u32;
                    if unsafe {
                        RegQueryValueExW(key.0, val_wide.as_ptr(), null(), &mut kind, null_mut(), &mut size)
                    } == 0 && kind == REG_SZ && size > 0 && size <= 65536 && size % 2 == 0
                    {
                        let mut buf = vec![0u16; size as usize / 2];
                        if unsafe {
                            RegQueryValueExW(key.0, val_wide.as_ptr(), null(), &mut kind, buf.as_mut_ptr().cast(), &mut size)
                        } == 0
                        {
                            let text = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_owned();
                            if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                                if parsed.is_object() {
                                    existing = parsed;
                                }
                            }
                        }
                    }
                    if plan.action == "install" {
                        existing.as_object_mut().unwrap().insert(
                            ext_id.clone(),
                            json!({
                                "installation_mode": "normal_installed",
                                "update_url": update_url,
                            }),
                        );
                    } else {
                        existing.as_object_mut().unwrap().remove(&ext_id);
                    }
                    let encoded = serde_json::to_string(&existing).map_err(invalid_data)?;
                    let encoded_wide = wide(OsStr::new(&encoded))?;
                    registry::checked(unsafe {
                        RegSetValueExW(
                            key.0,
                            val_wide.as_ptr(),
                            0,
                            REG_SZ,
                            encoded_wide.as_ptr().cast(),
                            (encoded_wide.len() * 2) as u32,
                        )
                    })?;
                    registry::checked(unsafe { RegFlushKey(key.0) })?;
                    if plan.action == "install" {
                        report.written_paths.push(format!(r"HKLM\{policy_subkey}\ExtensionSettings"));
                    } else {
                        report.removed_paths.push(format!(r"HKLM\{policy_subkey}\ExtensionSettings[{ext_id}]"));
                    }
                    touched = true;
                }
            }
            if let Some(ext_subkey) = windows_browser_ext_subkey(browser_id, &ext_id) {
                let key_wide = wide(OsStr::new(&ext_subkey))?;
                if plan.action == "install" {
                    let name_wide = wide(OsStr::new("update_url"))?;
                    let value_wide = wide(OsStr::new(&update_url))?;
                    for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
                        let mut key = null_mut();
                        if unsafe {
                            RegCreateKeyExW(
                                HKEY_LOCAL_MACHINE,
                                key_wide.as_ptr(),
                                0,
                                null(),
                                REG_OPTION_NON_VOLATILE,
                                KEY_READ | KEY_WRITE | view,
                                null(),
                                &mut key,
                                null_mut(),
                            )
                        } == 0
                        {
                            let key = registry::Key(key);
                            let _ = unsafe {
                                RegSetValueExW(
                                    key.0,
                                    name_wide.as_ptr(),
                                    0,
                                    REG_SZ,
                                    value_wide.as_ptr().cast(),
                                    (value_wide.len() * 2) as u32,
                                )
                            };
                            let _ = unsafe { RegFlushKey(key.0) };
                            touched = true;
                        }
                    }
                    report.written_paths.push(format!(r"HKLM\{ext_subkey}"));
                } else {
                    for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
                        let _ = unsafe { RegDeleteKeyExW(HKEY_LOCAL_MACHINE, key_wide.as_ptr(), view, 0) };
                    }
                    report.removed_paths.push(format!(r"HKLM\{ext_subkey}"));
                    touched = true;
                }
            }
            if touched {
                report.applied_browsers.push(browser_id.clone());
            } else {
                report.skipped_browsers.push(browser_id.clone());
            }
        } else if browser_id == "firefox" {
            let install_url = if let Some(xpi_src) = &plan.firefox_xpi_source {
                let prog_data = std::env::var_os("PROGRAMDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
                let dest = prog_data.join(r"VidGrab\extension\vidgrab-firefox-extension.xpi");
                if plan.action == "install" {
                    if let Some(parent) = dest.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    fs::copy(xpi_src, &dest)?;
                    report.written_paths.push(dest.to_string_lossy().into_owned());
                }
                let uri_path = dest.to_string_lossy().replace('\\', "/");
                Some(format!("file:///{uri_path}"))
            } else {
                plan.firefox_amo_url.clone()
            };
            if let Some(url) = install_url {
                let ff_key = r"SOFTWARE\Policies\Mozilla\Firefox";
                let key_wide = wide(OsStr::new(ff_key))?;
                let val_wide = wide(OsStr::new("ExtensionSettings"))?;
                let mut key = null_mut();
                if unsafe {
                    RegCreateKeyExW(
                        HKEY_LOCAL_MACHINE,
                        key_wide.as_ptr(),
                        0,
                        null(),
                        REG_OPTION_NON_VOLATILE,
                        KEY_READ | KEY_WRITE,
                        null(),
                        &mut key,
                        null_mut(),
                    )
                } == 0
                {
                    let key = registry::Key(key);
                    let body = if plan.action == "install" {
                        json!({
                            plan.firefox_id.clone(): {
                                "installation_mode": "normal_installed",
                                "install_url": url,
                            }
                        })
                    } else {
                        json!({})
                    };
                    let encoded = serde_json::to_string(&body).map_err(invalid_data)?;
                    let encoded_wide = wide(OsStr::new(&encoded))?;
                    let _ = unsafe {
                        RegSetValueExW(
                            key.0,
                            val_wide.as_ptr(),
                            0,
                            REG_SZ,
                            encoded_wide.as_ptr().cast(),
                            (encoded_wide.len() * 2) as u32,
                        )
                    };
                    let _ = unsafe { RegFlushKey(key.0) };
                    report.applied_browsers.push(browser_id.clone());
                }
            } else {
                report.skipped_browsers.push(browser_id.clone());
            }
        } else {
            report.skipped_browsers.push(browser_id.clone());
        }
    }

    Ok(report)
}

/// Trigger OS-native graphical elevation (`pkexec` on Linux, UAC on Windows, Admin dialog on macOS)
/// to run `helper_exe --apply-extension-install <plan.json>`.
pub fn invoke_elevated_plan(
    helper_exe: &Path,
    plan: &ElevatedInstallPlan,
) -> io::Result<ElevatedApplyReport> {
    plan.validate()?;
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let hex = format!("{:016x}", u64::from_ne_bytes(nonce));
    // Place plan/result inside a user-owned temp directory so unprivileged cleanup can always
    // remove root-written result.json without hitting /tmp sticky-bit permission errors.
    let work_dir = std::env::temp_dir().join(format!("vidgrab-ext-{hex}"));
    #[cfg(unix)]
    DirBuilder::new().mode(0o700).create(&work_dir)?;
    #[cfg(windows)]
    fs::create_dir(&work_dir)?;
    let plan_path = work_dir.join("plan.json");
    let result_path = work_dir.join("result.json");

    let mut plan_with_result = plan.clone();
    plan_with_result.result_path = Some(result_path.clone());
    let plan_bytes = json_bytes(&plan_with_result)?;
    #[cfg(unix)]
    {
        fs::write(&plan_path, &plan_bytes)?;
        let _ = fs::set_permissions(&plan_path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        fs::write(&plan_path, &plan_bytes)?;
    }

    let status = run_elevated_helper(helper_exe, &plan_path);
    let report = fs::read(&result_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ElevatedApplyReport>(&bytes).ok());
    let _ = fs::remove_dir_all(&work_dir);

    match status {
        Ok(code) if code == 0 => Ok(report.unwrap_or_default()),
        Ok(126) | Ok(127) => Err(permission_denied(
            "Administrator authentication was cancelled or pkexec is unavailable.",
        )),
        Ok(code) => Err(io::Error::other(format!(
            "Elevated extension installer exited with code {code}."
        ))),
        Err(err) => Err(err),
    }
}

#[cfg(target_os = "linux")]
fn run_elevated_helper(helper_exe: &Path, plan_path: &Path) -> io::Result<i32> {
    let out = Command::new("pkexec")
        .arg(helper_exe)
        .arg("--apply-extension-install")
        .arg(plan_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|err| {
            if err.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Graphical sudo (pkexec) was not found on this system.",
                )
            } else {
                err
            }
        })?;
    Ok(out.status.code().unwrap_or(1))
}

#[cfg(windows)]
fn run_elevated_helper(helper_exe: &Path, plan_path: &Path) -> io::Result<i32> {
    // Pass paths strictly via environment variables to avoid any shell quoting or Unicode issues.
    let ps_script = "$p = Start-Process -FilePath $env:VIDGRAB_ELEV_EXE -ArgumentList @('--apply-extension-install', $env:VIDGRAB_ELEV_PLAN) -Verb RunAs -WindowStyle Hidden -Wait -PassThru; if ($null -eq $p) { exit 126 }; exit $p.ExitCode";
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", ps_script])
        .env("VIDGRAB_ELEV_EXE", helper_exe)
        .env("VIDGRAB_ELEV_PLAN", plan_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    Ok(out.status.code().unwrap_or(1))
}

#[cfg(target_os = "macos")]
fn run_elevated_helper(helper_exe: &Path, plan_path: &Path) -> io::Result<i32> {
    let esc = |p: &Path| {
        let s = p.to_string_lossy().replace('\'', "'\\''");
        format!("'{s}'")
    };
    let cmd = format!("{} --apply-extension-install {}", esc(helper_exe), esc(plan_path));
    let as_cmd = cmd.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("do shell script \"{as_cmd}\" with administrator privileges");
    let out = Command::new("osascript")
        .args(["-e", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()?;
    Ok(out.status.code().unwrap_or(1))
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FlatpakBridgeStatus {
    pub applied: bool,
    pub changed: bool,
}

/// Grant a Flatpak browser user-level access to VidGrab's native bridge directory (so
/// NativeMessagingHosts can run `vidgrab-native-host` and reach `control.sock`) plus read-only
/// access to its policy directory when the Flatpak does not already mount `host-etc`.
#[cfg(target_os = "linux")]
pub fn ensure_flatpak_bridge_access(browser_id: &str, dirs: &UserDirs) -> FlatpakBridgeStatus {
    let Some(app_id) = flatpak_app_id(browser_id) else {
        return FlatpakBridgeStatus::default();
    };
    let mut fs_entries: Vec<String> = Vec::new();
    if matches!(browser_id, "firefox_flatpak" | "zen_flatpak" | "librewolf_flatpak") {
        fs_entries.push("/usr/share/vidgrab/extension:ro".to_owned());
    } else {
        let bridge_root = dirs.data_home.join("vidgrab-p02");
        fs_entries.push(format!("{}:rw", bridge_root.to_string_lossy()));
        // Brave & Chrome Flatpaks ship with host-etc; Vivaldi/Chromium/Edge/Opera Flatpaks may not.
        if !matches!(browser_id, "chrome_flatpak" | "brave_flatpak") {
            if let Some(policy_dir) = linux_policy_dir(browser_id).and_then(Path::parent) {
                fs_entries.push(format!("{}:ro", policy_dir.to_string_lossy()));
            }
        }
    }
    let existing = Command::new("flatpak")
        .args(["override", "--user", "--show", app_id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    let missing: Vec<String> = fs_entries
        .into_iter()
        .filter(|entry| {
            let bare = entry.trim_end_matches(":rw").trim_end_matches(":ro");
            !existing.contains(entry) && !existing.contains(&format!("{bare};"))
        })
        .collect();
    if missing.is_empty() {
        return FlatpakBridgeStatus { applied: true, changed: false };
    }
    let mut cmd = Command::new("flatpak");
    cmd.args(["override", "--user"]);
    for entry in &missing {
        cmd.arg(format!("--filesystem={entry}"));
    }
    cmd.arg(app_id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let ok = cmd.status().is_ok_and(|s| s.success());
    FlatpakBridgeStatus { applied: ok, changed: ok }
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_flatpak_bridge_access(_browser_id: &str, _dirs: &UserDirs) -> FlatpakBridgeStatus {
    FlatpakBridgeStatus::default()
}

#[cfg(unix)]
fn unix_external_extension_path(browser_id: &str, store_id: &str, dirs: &UserDirs) -> Option<PathBuf> {
    let filename = format!("{store_id}.json");
    #[cfg(target_os = "linux")]
    let dir = match browser_id {
        "chrome" => dirs.config_home.join("google-chrome/External Extensions"),
        "chromium" => dirs.config_home.join("chromium/External Extensions"),
        "brave" => dirs.config_home.join("BraveSoftware/Brave-Browser/External Extensions"),
        "edge" => dirs.config_home.join("microsoft-edge/External Extensions"),
        "vivaldi" => dirs.config_home.join("vivaldi/External Extensions"),
        "opera" => dirs.config_home.join("opera/External Extensions"),
        _ => return None,
    };
    #[cfg(target_os = "macos")]
    let dir = {
        let app_support = dirs.home.join("Library/Application Support");
        match browser_id {
            "chrome" => app_support.join("Google/Chrome/External Extensions"),
            "chromium" => app_support.join("Chromium/External Extensions"),
            "brave" => app_support.join("BraveSoftware/Brave-Browser/External Extensions"),
            "edge" => app_support.join("Microsoft Edge/External Extensions"),
            "vivaldi" => app_support.join("Vivaldi/External Extensions"),
            _ => return None,
        }
    };
    Some(dir.join(filename))
}

#[cfg(unix)]
fn register_chromium_external(
    browser_id: &str,
    store_id: &str,
    update_url: &str,
    dirs: &UserDirs,
) -> io::Result<bool> {
    validate_dirs(dirs)?;
    let Some(path) = unix_external_extension_path(browser_id, store_id, dirs) else {
        return Ok(false);
    };
    check_destination(&path)?;
    if let Some(parent) = path.parent() {
        private_directory(parent)?;
    }
    let payload = json!({ "external_update_url": update_url });
    atomic_write(&path, &json_bytes(&payload)?, 0o600)?;
    Ok(true)
}

#[cfg(windows)]
fn register_chromium_external(
    browser_id: &str,
    store_id: &str,
    update_url: &str,
    dirs: &UserDirs,
) -> io::Result<bool> {
    use crate::windows::{registry, wide};
    use std::ffi::OsStr;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::*;

    validate_dirs(dirs)?;
    let Some(key_path) = windows_browser_ext_subkey(browser_id, store_id) else {
        return Ok(false);
    };
    let key_wide = wide(OsStr::new(&key_path))?;
    let name_wide = wide(OsStr::new("update_url"))?;
    let value_wide = wide(OsStr::new(update_url))?;
    for view in [KEY_WOW64_32KEY, KEY_WOW64_64KEY] {
        registry::reject_links(&key_path, view)?;
        let mut key = null_mut();
        registry::checked(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key_wide.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE | view,
                null(),
                &mut key,
                null_mut(),
            )
        })?;
        let key = registry::Key(key);
        registry::checked(unsafe {
            RegSetValueExW(
                key.0,
                name_wide.as_ptr(),
                0,
                REG_SZ,
                value_wide.as_ptr().cast(),
                (value_wide.len() * 2) as u32,
            )
        })?;
        registry::checked(unsafe { RegFlushKey(key.0) })?;
    }
    Ok(true)
}

fn firefox_sideload_path(dirs: &UserDirs) -> PathBuf {
    let filename = format!("{}.xpi", firefox_id());
    #[cfg(target_os = "linux")]
    {
        dirs.home
            .join(".mozilla/extensions")
            .join(FIREFOX_APP_GUID)
            .join(filename)
    }
    #[cfg(target_os = "macos")]
    {
        dirs.home
            .join("Library/Application Support/Mozilla/Extensions")
            .join(FIREFOX_APP_GUID)
            .join(filename)
    }
    #[cfg(windows)]
    {
        let roaming = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs.home.join(r"AppData\Roaming"));
        roaming
            .join(r"Mozilla\Extensions")
            .join(FIREFOX_APP_GUID)
            .join(filename)
    }
}

fn sideload_firefox_xpi(xpi_src: &Path, dirs: &UserDirs) -> io::Result<PathBuf> {
    validate_dirs(dirs)?;
    let meta = fs::symlink_metadata(xpi_src)?;
    if meta.is_symlink() || !meta.is_file() {
        return Err(permission_denied("Firefox XPI must be a regular file"));
    }
    let dest = firefox_sideload_path(dirs);
    check_destination(&dest)?;
    if let Some(parent) = dest.parent() {
        private_directory(parent)?;
    }
    let bytes = fs::read(xpi_src)?;
    atomic_write(&dest, &bytes, 0o600)?;
    Ok(dest)
}

fn sanitize_profile_dir(profile: Option<&str>) -> Option<&str> {
    let p = profile?.trim();
    if p.is_empty() || p.len() > 128 || p.contains('/') || p.contains('\\') || p.contains("..") || p.chars().any(char::is_control) {
        None
    } else {
        Some(p)
    }
}

/// Launch `browser_id` directly into the chosen profile (`--profile-directory=<dir>` for
/// Chromium browsers so it NEVER gets stuck on "Who's using Chrome?").
#[cfg(target_os = "linux")]
pub fn launch_browser_target(browser_id: &str, target: &str, profile_dir: Option<&str>) -> bool {
    let profile = sanitize_profile_dir(profile_dir);
    let is_chromium = browser_meta(browser_id).is_some_and(|m| m.1 == "chromium");

    if let Some(app_id) = flatpak_app_id(browser_id) {
        let mut cmd = Command::new("flatpak");
        cmd.args(["run", app_id]);
        if is_chromium {
            if let Some(p) = profile {
                cmd.arg(format!("--profile-directory={p}"));
            }
        }
        if !target.is_empty() {
            cmd.arg(target);
        }
        return cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok();
    }
    let bins: &[&str] = match browser_id {
        "chrome" => &["google-chrome", "google-chrome-stable"],
        "chromium" => &["chromium", "chromium-browser"],
        "brave" => &["brave-browser", "brave"],
        "edge" => &["microsoft-edge", "microsoft-edge-stable"],
        "vivaldi" => &["vivaldi", "vivaldi-stable"],
        "opera" => &["opera"],
        "thorium" => &["thorium-browser", "thorium"],
        "firefox" => &["firefox"],
        "zen" => &["zen-browser", "zen"],
        "librewolf" => &["librewolf"],
        "floorp" => &["floorp"],
        "waterfox" => &["waterfox"],
        _ => &[],
    };
    for bin in bins {
        let mut cmd = Command::new(bin);
        if is_chromium {
            if let Some(p) = profile {
                cmd.arg(format!("--profile-directory={p}"));
            }
        }
        if !target.is_empty() {
            cmd.arg(target);
        }
        if cmd
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "macos")]
pub fn launch_browser_target(browser_id: &str, target: &str, profile_dir: Option<&str>) -> bool {
    let app_name = match browser_id {
        "chrome" => "Google Chrome",
        "chromium" => "Chromium",
        "brave" => "Brave Browser",
        "edge" => "Microsoft Edge",
        "vivaldi" => "Vivaldi",
        "opera" => "Opera",
        "opera_gx" => "Opera GX",
        "arc" => "Arc",
        "firefox" => "Firefox",
        "zen" => "Zen Browser",
        "librewolf" => "LibreWolf",
        "waterfox" => "Waterfox",
        _ => return false,
    };
    let is_chromium = browser_meta(browser_id).is_some_and(|m| m.1 == "chromium");
    let mut cmd = Command::new("open");
    cmd.args(["-a", app_name]);
    if !target.is_empty() {
        cmd.arg(target);
    }
    if is_chromium {
        if let Some(p) = sanitize_profile_dir(profile_dir) {
            cmd.args(["--args", &format!("--profile-directory={p}")]);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(windows)]
pub fn launch_browser_target(browser_id: &str, target: &str, profile_dir: Option<&str>) -> bool {
    let rel_paths: &[&str] = match browser_id {
        "chrome" => &[r"Google\Chrome\Application\chrome.exe"],
        "brave" => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
        "edge" => &[r"Microsoft\Edge\Application\msedge.exe"],
        "vivaldi" => &[r"Vivaldi\Application\vivaldi.exe"],
        "opera" => &[r"Programs\Opera\opera.exe", r"Opera\opera.exe"],
        "opera_gx" => &[r"Programs\Opera GX\opera.exe", r"Opera GX\opera.exe"],
        "chromium" => &[r"Chromium\Application\chrome.exe"],
        "firefox" => &[r"Mozilla Firefox\firefox.exe"],
        "zen" => &[r"Zen Browser\zen.exe"],
        "librewolf" => &[r"LibreWolf\librewolf.exe"],
        "floorp" => &[r"Ablaze Floorp\floorp.exe"],
        "waterfox" => &[r"Waterfox\waterfox.exe"],
        _ => &[],
    };
    let is_chromium = browser_meta(browser_id).is_some_and(|m| m.1 == "chromium");
    let profile = sanitize_profile_dir(profile_dir);
    let roots = [
        std::env::var_os("PROGRAMFILES").map(PathBuf::from),
        std::env::var_os("PROGRAMFILES(X86)").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    ];
    for root in roots.into_iter().flatten() {
        for rel in rel_paths {
            let exe = root.join(rel);
            if exe.is_file() {
                let mut cmd = Command::new(exe);
                if is_chromium {
                    if let Some(p) = profile {
                        cmd.arg(format!("--profile-directory={p}"));
                    }
                }
                if !target.is_empty() {
                    cmd.arg(target);
                }
                if cmd
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .is_ok()
                {
                    return true;
                }
            }
        }
    }
    false
}

#[derive(Clone, Debug, Serialize)]
pub struct ExtensionInstallPlan {
    pub browser_id: String,
    pub browser_name: String,
    pub family: String,
    pub mode: String,
    pub elevated: bool,
    pub registered_external: bool,
    pub browser_launched: bool,
    pub folder_path: Option<String>,
    pub extensions_url: String,
    pub store_url: Option<String>,
    pub applied_browsers: Vec<String>,
    pub message: String,
}

/// Guided/manual fallback install: opens the exact browser profile + bundled folder without sudo.
pub fn install_manual_guided(
    browser_id: &str,
    profile_dir: Option<&str>,
    dirs: &UserDirs,
    assets: Option<&ExtensionAssets>,
) -> io::Result<ExtensionInstallPlan> {
    let (browser_name, family, extensions_url) = browser_meta(browser_id)
        .ok_or_else(|| invalid_data(format!("Unsupported browser '{browser_id}'")))?;

    if family == "chromium" {
        let folder = assets.map(|a| a.chromium_dir.to_string_lossy().into_owned());
        // Pass empty target when launching Chrome/Brave with --profile-directory so it opens
        // directly into the chosen profile instead of getting stuck on "Who's using Chrome?".
        let effective_profile = profile_dir.or(Some("Default"));
        let browser_launched = launch_browser_target(browser_id, "", effective_profile);
        let message = match (&folder, browser_launched) {
            (Some(path), true) => format!(
                "Opened {browser_name} (profile: {}) and the bundled extension folder ({path}). Open {extensions_url}, turn on Developer mode → Load unpacked → paste the copied path.",
                effective_profile.unwrap_or("Default")
            ),
            (Some(path), false) => format!(
                "Opened the bundled extension folder ({path}). Open {extensions_url} in {browser_name}, turn on Developer mode → Load unpacked, and paste the copied path."
            ),
            (None, _) => format!(
                "Open {extensions_url} in {browser_name}, turn on Developer mode, and load the VidGrab extension folder."
            ),
        };
        return Ok(ExtensionInstallPlan {
            browser_id: browser_id.to_owned(),
            browser_name: browser_name.to_owned(),
            family: family.to_owned(),
            mode: "unpacked_guided".to_owned(),
            elevated: false,
            registered_external: false,
            browser_launched,
            folder_path: folder,
            extensions_url: extensions_url.to_owned(),
            store_url: None,
            applied_browsers: Vec::new(),
            message,
        });
    }

    if let Some(xpi) = assets.and_then(|a| a.firefox_signed_xpi.as_ref()) {
        let sideloaded = sideload_firefox_xpi(xpi, dirs)?;
        let target = sideloaded.to_string_lossy().into_owned();
        let browser_launched = launch_browser_target(browser_id, &target, None);
        return Ok(ExtensionInstallPlan {
            browser_id: browser_id.to_owned(),
            browser_name: browser_name.to_owned(),
            family: family.to_owned(),
            mode: "firefox_signed_xpi".to_owned(),
            elevated: false,
            registered_external: true,
            browser_launched,
            folder_path: Some(target),
            extensions_url: "about:addons".to_owned(),
            store_url: None,
            applied_browsers: vec![browser_id.to_owned()],
            message: format!("Sideloaded the signed VidGrab add-on and opened {browser_name} — click Add when prompted."),
        });
    }

    if let Some(amo_url) = firefox_amo_url() {
        let browser_launched = launch_browser_target(browser_id, &amo_url, None);
        return Ok(ExtensionInstallPlan {
            browser_id: browser_id.to_owned(),
            browser_name: browser_name.to_owned(),
            family: family.to_owned(),
            mode: "firefox_amo".to_owned(),
            elevated: false,
            registered_external: false,
            browser_launched,
            folder_path: assets
                .and_then(|a| a.firefox_dir.as_ref().or(Some(&a.root)))
                .map(|p| p.to_string_lossy().into_owned()),
            extensions_url: "about:addons".to_owned(),
            store_url: Some(amo_url),
            applied_browsers: vec![browser_id.to_owned()],
            message: format!("Opened Mozilla Add-ons for {browser_name} — click Add to Firefox."),
        });
    }

    let ff_folder = assets
        .and_then(|a| a.firefox_dir.as_ref().or(Some(&a.root)))
        .map(|p| p.to_string_lossy().into_owned());
    let browser_launched = launch_browser_target(browser_id, extensions_url, None);
    let message = match (&ff_folder, browser_launched) {
        (Some(path), true) => format!(
            "Opened {browser_name} ({extensions_url}) and the bundled Firefox folder ({path}). Click Load Temporary Add-on… and pick manifest.json (path copied)."
        ),
        (Some(path), false) => format!(
            "Opened the bundled Firefox folder ({path}). Open {extensions_url} in {browser_name}, click Load Temporary Add-on…, and pick manifest.json."
        ),
        (None, _) => format!(
            "Open {extensions_url} in {browser_name} and load the packaged Firefox extension."
        ),
    };
    Ok(ExtensionInstallPlan {
        browser_id: browser_id.to_owned(),
        browser_name: browser_name.to_owned(),
        family: family.to_owned(),
        mode: "unpacked_guided".to_owned(),
        elevated: false,
        registered_external: false,
        browser_launched,
        folder_path: ff_folder,
        extensions_url: extensions_url.to_owned(),
        store_url: None,
        applied_browsers: Vec::new(),
        message,
    })
}

/// Validate a user-supplied Firefox `.xpi` file before elevated/sideload installation.
/// Checks that it is a regular non-symlink ZIP containing `manifest.json` and detects whether
/// Mozilla's signature (`META-INF/mozilla.rsa`) is present.
pub fn validate_firefox_xpi(xpi_path: &Path) -> io::Result<bool> {
    let meta = fs::symlink_metadata(xpi_path)?;
    if meta.is_symlink() || !meta.is_file() {
        return Err(permission_denied("Selected Firefox .xpi must be a regular file"));
    }
    if meta.len() < 30 || meta.len() > 32 * 1024 * 1024 {
        return Err(invalid_data("Selected file is not a valid Firefox .xpi package"));
    }
    let bytes = fs::read(xpi_path)?;
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(invalid_data("Selected .xpi file must be a valid ZIP/XPI archive"));
    }
    // Scan local/central directory headers cheaply without pulling extra crate dependencies.
    let has_manifest = bytes.windows(b"manifest.json".len()).any(|w| w == b"manifest.json");
    if !has_manifest {
        return Err(invalid_data("Selected .xpi archive does not contain manifest.json"));
    }
    let mozilla_signed = bytes
        .windows(b"META-INF/mozilla.rsa".len())
        .any(|w| w == b"META-INF/mozilla.rsa");
    Ok(mozilla_signed)
}

/// Install a user-chosen Mozilla-signed `.xpi` permanently across Firefox browsers via elevated
/// policy + per-user sideloading.
pub fn install_signed_firefox_xpi(
    xpi_path: &Path,
    browser_ids: &[String],
    helper_exe: &Path,
    dirs: &UserDirs,
) -> io::Result<ExtensionInstallPlan> {
    let mozilla_signed = validate_firefox_xpi(xpi_path)?;
    if !mozilla_signed {
        return Err(invalid_data(
            "This .xpi is not signed by Mozilla (missing META-INF/mozilla.rsa). Standard release Firefox blocks unsigned permanent add-ons — sign vidgrab-firefox-extension.zip for free on addons.mozilla.org (Unlisted / Self-distributed) first.",
        ));
    }
    let ff_targets: Vec<String> = if browser_ids.is_empty() {
        vec!["firefox".to_owned()]
    } else {
        browser_ids
            .iter()
            .filter(|id| browser_meta(id).is_some_and(|m| m.1 == "firefox"))
            .cloned()
            .collect()
    };
    if ff_targets.is_empty() {
        return Err(invalid_data("Select at least one Firefox browser target"));
    }
    for id in &ff_targets {
        let _ = ensure_flatpak_bridge_access(id, dirs);
    }
    let _ = sideload_firefox_xpi(xpi_path, dirs);
    let placeholder_chrome = chrome_origin()
        .trim_start_matches("chrome-extension://")
        .trim_end_matches('/')
        .to_owned();
    let plan = ElevatedInstallPlan {
        plan_version: 1,
        action: "install".to_owned(),
        browsers: ff_targets.clone(),
        extension_id: placeholder_chrome,
        extension_version: "1.0.0".to_owned(),
        crx_source: None,
        update_url: LOCAL_CRX_UPDATE_URL.to_owned(),
        chrome_store_id: None,
        edge_store_id: None,
        firefox_id: firefox_id().to_owned(),
        firefox_xpi_source: Some(xpi_path.to_path_buf()),
        firefox_amo_url: None,
        result_path: None,
    };
    let report = invoke_elevated_plan(helper_exe, &plan)?;
    let applied_names: Vec<&str> = report
        .applied_browsers
        .iter()
        .filter_map(|id| browser_meta(id).map(|m| m.0))
        .collect();
    let primary_id = &ff_targets[0];
    let primary_name = browser_meta(primary_id).map(|m| m.0).unwrap_or("Mozilla Firefox");
    let message = if applied_names.is_empty() {
        format!("Sideloaded the signed add-on for {primary_name}. Restart {primary_name} to enable VidGrab.")
    } else {
        format!(
            "Installed signed VidGrab add-on permanently for {}. Restart the browser — VidGrab will appear automatically.",
            applied_names.join(", ")
        )
    };
    Ok(ExtensionInstallPlan {
        browser_id: primary_id.clone(),
        browser_name: primary_name.to_owned(),
        family: "firefox".to_owned(),
        mode: "firefox_signed_xpi".to_owned(),
        elevated: true,
        registered_external: true,
        browser_launched: false,
        folder_path: Some(xpi_path.to_string_lossy().into_owned()),
        extensions_url: "about:addons".to_owned(),
        store_url: None,
        applied_browsers: report.applied_browsers,
        message,
    })
}

/// Real 1-click elevated install across one or more selected browsers.
/// Prompts for OS graphical sudo (`pkexec`) / Windows UAC (`RunAs`) / macOS Admin when
/// writing system policies/external CRX3 descriptors.
pub fn install_elevated_for_browsers(
    browser_ids: &[String],
    helper_exe: &Path,
    dirs: &UserDirs,
    assets: Option<&ExtensionAssets>,
    profile_dir: Option<&str>,
) -> io::Result<ExtensionInstallPlan> {
    if browser_ids.is_empty() {
        return Err(invalid_data("Select at least one browser to install into"));
    }
    let primary_id = &browser_ids[0];
    let (primary_name, primary_family, primary_ext_url) = browser_meta(primary_id)
        .ok_or_else(|| invalid_data(format!("Unsupported browser '{primary_id}'")))?;

    let Some(assets) = assets else {
        return install_manual_guided(primary_id, profile_dir, dirs, None);
    };

    // Start the read-only loopback CRX3 update server if a bundled CRX3 is available.
    start_crx_update_server(assets);

    // Ensure user-scoped Flatpak sandbox bridge access (no sudo needed).
    let mut flatpak_restart_names: Vec<&str> = Vec::new();
    for id in browser_ids {
        let fp = ensure_flatpak_bridge_access(id, dirs);
        if fp.changed {
            if let Some((name, _, _)) = browser_meta(id) {
                flatpak_restart_names.push(name);
            }
        }
    }

    // Separate browsers that can be installed via elevated system policy/CRX vs fallback.
    let crx_ext_id = assets.effective_chromium_id(primary_id);
    let has_chromium_targets = browser_ids
        .iter()
        .any(|id| browser_meta(id).is_some_and(|m| m.1 == "chromium"));
    let has_signed_firefox = assets.firefox_signed_xpi.is_some() || assets.firefox_amo_url.is_some();

    // If user ONLY clicked a Firefox browser and we don't have a Mozilla-signed .xpi / AMO URL yet,
    // open Firefox directly into about:debugging with the bundled firefox/ folder and explain honestly.
    if !has_chromium_targets && !has_signed_firefox {
        return install_manual_guided(primary_id, profile_dir, dirs, Some(assets));
    }

    let Some(ext_id) = crx_ext_id.or_else(|| {
        // Valid placeholder ID only when exclusively installing signed Firefox via policy.
        Some(
            chrome_origin()
                .trim_start_matches("chrome-extension://")
                .trim_end_matches('/')
                .to_owned(),
        )
    }) else {
        return install_manual_guided(primary_id, profile_dir, dirs, Some(assets));
    };

    let update_url = if assets.chrome_store_id.is_some() {
        CHROME_UPDATE_URL.to_owned()
    } else if assets.edge_store_id.is_some() && browser_ids.iter().all(|b| b.starts_with("edge")) {
        EDGE_UPDATE_URL.to_owned()
    } else {
        LOCAL_CRX_UPDATE_URL.to_owned()
    };

    // Also register HKCU / user external extensions when store IDs are present.
    if let Some(store_id) = assets.chrome_store_id.as_deref() {
        for id in browser_ids {
            let _ = register_chromium_external(id, store_id, CHROME_UPDATE_URL, dirs);
        }
    }
    if let Some(xpi) = assets.firefox_signed_xpi.as_deref() {
        if browser_ids
            .iter()
            .any(|id| browser_meta(id).is_some_and(|m| m.1 == "firefox"))
        {
            let _ = sideload_firefox_xpi(xpi, dirs);
        }
    }

    let elevated_plan = ElevatedInstallPlan {
        plan_version: 1,
        action: "install".to_owned(),
        browsers: browser_ids.to_vec(),
        extension_id: ext_id.clone(),
        extension_version: assets.crx_version.clone().unwrap_or_else(|| "1.0.0".to_owned()),
        crx_source: assets.crx_path.clone(),
        update_url,
        chrome_store_id: assets.chrome_store_id.clone(),
        edge_store_id: assets.edge_store_id.clone(),
        firefox_id: firefox_id().to_owned(),
        firefox_xpi_source: assets.firefox_signed_xpi.clone(),
        firefox_amo_url: assets.firefox_amo_url.clone(),
        result_path: None,
    };

    let report = invoke_elevated_plan(helper_exe, &elevated_plan)?;
    let applied_names: Vec<&str> = report
        .applied_browsers
        .iter()
        .filter_map(|id| browser_meta(id).map(|m| m.0))
        .collect();

    let mut message = if applied_names.is_empty() {
        format!(
            "No system policy was written for {primary_name}. Use Manual / Load unpacked if this browser blocks external installs."
        )
    } else {
        let joined = applied_names.join(", ");
        #[cfg(windows)]
        let extra = if assets.chrome_store_id.is_none() && assets.edge_store_id.is_none() {
            " (Note: consumer Windows Chrome may require Chrome Web Store publishing or Manual Load unpacked if off-store policies are blocked.)"
        } else {
            ""
        };
        #[cfg(not(windows))]
        let extra = "";
        format!(
            "Installed VidGrab extension for {joined} across all profiles. Fully quit and reopen the browser while VidGrab is open — the VidGrab icon will appear and connect automatically.{extra}"
        )
    };

    if !flatpak_restart_names.is_empty() {
        message.push_str(&format!(
            " Updated Flatpak bridge permissions for {} — make sure to close all windows of it and reopen once.",
            flatpak_restart_names.join(", ")
        ));
    }

    if !report.skipped_browsers.is_empty() {
        let skipped_names: Vec<&str> = report
            .skipped_browsers
            .iter()
            .filter_map(|id| browser_meta(id).map(|m| m.0))
            .collect();
        if !skipped_names.is_empty() {
            message.push_str(&format!(
                " {} requires a Mozilla-signed .xpi (use Install signed .xpi… or Load Temporary Add-on).",
                skipped_names.join(", ")
            ));
        }
    }

    Ok(ExtensionInstallPlan {
        browser_id: primary_id.clone(),
        browser_name: primary_name.to_owned(),
        family: primary_family.to_owned(),
        mode: "elevated_system_install".to_owned(),
        elevated: true,
        registered_external: !report.applied_browsers.is_empty(),
        browser_launched: false,
        folder_path: Some(assets.chromium_dir.to_string_lossy().into_owned()),
        extensions_url: primary_ext_url.to_owned(),
        store_url: assets
            .chrome_store_id
            .as_ref()
            .map(|id| format!("https://chromewebstore.google.com/detail/vidgrab/{id}")),
        applied_browsers: report.applied_browsers,
        message,
    })
}

/// Remove VidGrab's system-level browser extension policies/external JSONs for `browser_ids`.
pub fn uninstall_elevated_for_browsers(
    browser_ids: &[String],
    helper_exe: &Path,
    assets: Option<&ExtensionAssets>,
) -> io::Result<ExtensionInstallPlan> {
    if browser_ids.is_empty() {
        return Err(invalid_data("Select at least one browser to uninstall from"));
    }
    let primary_id = &browser_ids[0];
    let (primary_name, primary_family, primary_ext_url) = browser_meta(primary_id)
        .ok_or_else(|| invalid_data(format!("Unsupported browser '{primary_id}'")))?;
    let ext_id = assets
        .and_then(|a| a.effective_chromium_id(primary_id))
        .unwrap_or_else(|| {
            chrome_origin()
                .trim_start_matches("chrome-extension://")
                .trim_end_matches('/')
                .to_owned()
        });
    let plan = ElevatedInstallPlan {
        plan_version: 1,
        action: "uninstall".to_owned(),
        browsers: browser_ids.to_vec(),
        extension_id: ext_id,
        extension_version: "1.0.0".to_owned(),
        crx_source: None,
        update_url: LOCAL_CRX_UPDATE_URL.to_owned(),
        chrome_store_id: assets.and_then(|a| a.chrome_store_id.clone()),
        edge_store_id: assets.and_then(|a| a.edge_store_id.clone()),
        firefox_id: firefox_id().to_owned(),
        firefox_xpi_source: None,
        firefox_amo_url: None,
        result_path: None,
    };
    let report = invoke_elevated_plan(helper_exe, &plan)?;
    let names: Vec<&str> = report
        .applied_browsers
        .iter()
        .filter_map(|id| browser_meta(id).map(|m| m.0))
        .collect();
    Ok(ExtensionInstallPlan {
        browser_id: primary_id.clone(),
        browser_name: primary_name.to_owned(),
        family: primary_family.to_owned(),
        mode: "elevated_uninstall".to_owned(),
        elevated: true,
        registered_external: false,
        browser_launched: false,
        folder_path: None,
        extensions_url: primary_ext_url.to_owned(),
        store_url: None,
        applied_browsers: report.applied_browsers,
        message: if names.is_empty() {
            format!("No system VidGrab extension policy was present for {primary_name}.")
        } else {
            format!("Removed VidGrab system extension install for {}. Restart the browser to apply.", names.join(", "))
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_root(prefix: &str) -> PathBuf {
        let base = std::env::temp_dir();
        #[cfg(unix)]
        let base = base.canonicalize().unwrap_or(base);
        let dir = base.join(format!(
            "vidgrab-extinst-{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn locates_packaged_chromium_firefox_crx_and_signed_xpi_assets() {
        let root = temp_root("locate");
        let app = root.join("bin/vidgrab-desktop");
        let engine = root.join("lib/VidGrab/engine/vidgrab-engine");
        let ext = root.join("lib/VidGrab/extension");
        fs::create_dir_all(app.parent().unwrap()).unwrap();
        fs::create_dir_all(engine.parent().unwrap()).unwrap();
        fs::create_dir_all(ext.join("chromium")).unwrap();
        fs::create_dir_all(ext.join("firefox")).unwrap();
        fs::write(ext.join("chromium/manifest.json"), b"{}").unwrap();
        fs::write(ext.join("firefox/manifest.json"), b"{}").unwrap();
        fs::write(ext.join("vidgrab-firefox-extension.zip"), b"PK\x05\x06").unwrap();
        fs::write(ext.join("vidgrab-firefox-extension.xpi"), b"signed-xpi").unwrap();
        fs::write(ext.join("vidgrab-chromium-extension.crx"), b"Cr24\x03\x00\x00\x00").unwrap();
        fs::write(
            ext.join("crx-info.json"),
            br#"{"extension_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","version":"1.0.0"}"#,
        )
        .unwrap();

        let assets = locate_assets(&app, &engine).expect("packaged extension assets");
        assert!(assets.chromium_dir.ends_with("extension/chromium"));
        assert!(assets.firefox_dir.as_ref().unwrap().ends_with("extension/firefox"));
        assert!(assets.firefox_zip.as_ref().unwrap().is_file());
        assert!(assets.firefox_signed_xpi.as_ref().unwrap().is_file());
        assert!(assets.crx_path.as_ref().unwrap().is_file());
        assert_eq!(
            assets.crx_extension_id.as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn elevated_plan_rejects_untrusted_update_urls_and_unknown_browsers() {
        let bad_url = ElevatedInstallPlan {
            plan_version: 1,
            action: "install".into(),
            browsers: vec!["chrome".into()],
            extension_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            extension_version: "1.0.0".into(),
            crx_source: None,
            update_url: "https://evil.example/updates.xml".into(),
            chrome_store_id: None,
            edge_store_id: None,
            firefox_id: "vidgrab@azaz.local".into(),
            firefox_xpi_source: None,
            firefox_amo_url: None,
            result_path: None,
        };
        assert!(bad_url.validate().is_err());

        let mut bad_browser = bad_url.clone();
        bad_browser.update_url = LOCAL_CRX_UPDATE_URL.into();
        bad_browser.browsers = vec!["../../etc".into()];
        assert!(bad_browser.validate().is_err());

        let mut ok_plan = bad_browser;
        ok_plan.browsers = vec!["chrome".into(), "brave_flatpak".into()];
        assert!(ok_plan.validate().is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn writes_external_extension_json_and_sideloads_firefox_xpi_safely() {
        let root = temp_root("unix-reg");
        let home = root.join("home");
        let dirs = UserDirs {
            data_home: home.join("data"),
            config_home: home.join("config"),
            home: home.clone(),
        };
        fs::create_dir_all(&dirs.data_home).unwrap();
        fs::create_dir_all(&dirs.config_home).unwrap();

        let store_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        assert!(register_chromium_external("chrome", store_id, CHROME_UPDATE_URL, &dirs).unwrap());
        let written = unix_external_extension_path("chrome", store_id, &dirs).unwrap();
        let body: Value = serde_json::from_slice(&fs::read(&written).unwrap()).unwrap();
        assert_eq!(body["external_update_url"], CHROME_UPDATE_URL);

        let xpi_src = root.join("signed.xpi");
        fs::write(&xpi_src, b"signed-addon-bytes").unwrap();
        let sideloaded = sideload_firefox_xpi(&xpi_src, &dirs).unwrap();
        assert_eq!(fs::read(&sideloaded).unwrap(), b"signed-addon-bytes");

        // Refuse symlinked XPI source.
        use std::os::unix::fs::symlink;
        let xpi_link = root.join("link.xpi");
        symlink(&xpi_src, &xpi_link).unwrap();
        assert!(sideload_firefox_xpi(&xpi_link, &dirs).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_chromium_profiles_from_local_state_safely() {
        let root = temp_root("profiles");
        fs::write(
            root.join("Local State"),
            br#"{
                "profile": {
                    "last_used": "Profile 1",
                    "info_cache": {
                        "Default": { "name": "Your Chrome" },
                        "Profile 1": { "name": "Antigravity" },
                        "../escape": { "name": "Bad" }
                    }
                }
            }"#,
        )
        .unwrap();
        let profiles = detect_chromium_profiles(&root);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].id, "Profile 1");
        assert_eq!(profiles[0].name, "Antigravity");
        assert!(profiles[0].is_last_used);
        assert_eq!(profiles[1].id, "Default");
        assert_eq!(profiles[1].name, "Your Chrome");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn validates_signed_vs_unsigned_firefox_xpi_packages() {
        let root = temp_root("xpi-check");
        let not_zip = root.join("bad.xpi");
        fs::write(&not_zip, b"not a zip file at all 12345678901234567890").unwrap();
        assert!(validate_firefox_xpi(&not_zip).is_err());

        let unsigned = root.join("unsigned.xpi");
        fs::write(&unsigned, b"PK\x03\x04dummy-zip-with-manifest.json-only-bytes").unwrap();
        assert_eq!(validate_firefox_xpi(&unsigned).unwrap(), false);

        let signed = root.join("signed.xpi");
        fs::write(&signed, b"PK\x03\x04dummy-zip-manifest.json-and-META-INF/mozilla.rsa-sig").unwrap();
        assert_eq!(validate_firefox_xpi(&signed).unwrap(), true);

        let _ = fs::remove_dir_all(&root);
    }
}
