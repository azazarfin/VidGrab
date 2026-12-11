//! IDM-style browser extension installation:
//! - Discovers packaged (`resources/extension/`) or repo extension assets.
//! - When store IDs (`VIDGRAB_CHROME_STORE_ID` / `VIDGRAB_EDGE_STORE_ID`) or a Mozilla-signed
//!   `vidgrab-firefox-extension.xpi` / `VIDGRAB_FIREFOX_AMO_URL` are present, registers the
//!   browser's External Extension / sideload pointer and launches the browser install prompt.
//! - Before store publishing, launches the detected browser directly to its extensions page
//!   and returns the bundled ready-to-load extension folder path for 1-click guided install.

use super::*;
use std::process::{Command, Stdio};

const CHROME_UPDATE_URL: &str = "https://clients2.google.com/service/update2/crx";
const EDGE_UPDATE_URL: &str = "https://edge.microsoft.com/extensionwebstorebase/v1/crx";
const FIREFOX_APP_GUID: &str = "{ec8030f7-c20a-464f-9b0e-13a3a9e97384}";

pub fn chrome_store_id() -> Option<String> {
    let raw = option_env!("VIDGRAB_CHROME_STORE_ID")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("VIDGRAB_CHROME_STORE_ID").ok())?;
    let trimmed = raw.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

pub fn edge_store_id() -> Option<String> {
    let raw = option_env!("VIDGRAB_EDGE_STORE_ID")
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| std::env::var("VIDGRAB_EDGE_STORE_ID").ok())?;
    let trimmed = raw.trim();
    if trimmed.len() == 32 && trimmed.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
        Some(trimmed.to_owned())
    } else {
        None
    }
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

#[derive(Clone, Debug, Serialize)]
pub struct ExtensionAssets {
    pub root: PathBuf,
    pub chromium_dir: PathBuf,
    pub firefox_dir: Option<PathBuf>,
    pub firefox_zip: Option<PathBuf>,
    pub firefox_signed_xpi: Option<PathBuf>,
    pub chrome_store_id: Option<String>,
    pub edge_store_id: Option<String>,
    pub firefox_amo_url: Option<String>,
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
            return Some(ExtensionAssets {
                root: canon,
                chromium_dir: packaged_chromium,
                firefox_dir: ff_dir.join("manifest.json").is_file().then_some(ff_dir),
                firefox_zip: ff_zip.is_file().then_some(ff_zip),
                firefox_signed_xpi: ff_xpi.is_file().then_some(ff_xpi),
                chrome_store_id: chrome_store_id(),
                edge_store_id: edge_store_id(),
                firefox_amo_url: firefox_amo_url(),
            });
        }
        if canon.join("manifest.json").is_file() {
            let ff_xpi = canon.join("vidgrab-firefox-extension.xpi");
            return Some(ExtensionAssets {
                root: canon.clone(),
                chromium_dir: canon,
                firefox_dir: None,
                firefox_zip: None,
                firefox_signed_xpi: ff_xpi.is_file().then_some(ff_xpi),
                chrome_store_id: chrome_store_id(),
                edge_store_id: edge_store_id(),
                firefox_amo_url: firefox_amo_url(),
            });
        }
    }
    None
}

#[derive(Clone, Debug, Serialize)]
pub struct ExtensionInstallPlan {
    pub browser_id: String,
    pub browser_name: String,
    pub family: String,
    pub mode: String,
    pub registered_external: bool,
    pub browser_launched: bool,
    pub folder_path: Option<String>,
    pub extensions_url: String,
    pub store_url: Option<String>,
    pub message: String,
}

fn browser_meta(browser_id: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match browser_id {
        "chrome" => Some(("Google Chrome", "chromium", "chrome://extensions")),
        "brave" => Some(("Brave Browser", "chromium", "brave://extensions")),
        "edge" => Some(("Microsoft Edge", "chromium", "edge://extensions")),
        "chromium" => Some(("Chromium", "chromium", "chrome://extensions")),
        "vivaldi" => Some(("Vivaldi", "chromium", "vivaldi://extensions")),
        "firefox" => Some(("Mozilla Firefox", "firefox", "about:debugging#/runtime/this-firefox")),
        "firefox_flatpak" => Some(("Firefox (Flatpak)", "firefox", "about:debugging#/runtime/this-firefox")),
        "zen" => Some(("Zen Browser", "firefox", "about:debugging#/runtime/this-firefox")),
        "librewolf" => Some(("LibreWolf", "firefox", "about:debugging#/runtime/this-firefox")),
        _ => None,
    }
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
    let key_path = match browser_id {
        "chrome" => format!(r"Software\Google\Chrome\Extensions\{store_id}"),
        "brave" => format!(r"Software\BraveSoftware\Brave-Browser\Extensions\{store_id}"),
        "edge" => format!(r"Software\Microsoft\Edge\Extensions\{store_id}"),
        "vivaldi" => format!(r"Software\Vivaldi\Extensions\{store_id}"),
        _ => return Ok(false),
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

#[cfg(target_os = "linux")]
fn launch_browser_target(browser_id: &str, target: &str) -> bool {
    if browser_id == "firefox_flatpak" {
        return Command::new("flatpak")
            .args(["run", "org.mozilla.firefox", target])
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
        "firefox" => &["firefox"],
        "zen" => &["zen-browser", "zen"],
        "librewolf" => &["librewolf"],
        _ => &[],
    };
    for bin in bins {
        if Command::new(bin)
            .arg(target)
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
fn launch_browser_target(browser_id: &str, target: &str) -> bool {
    let app_name = match browser_id {
        "chrome" => "Google Chrome",
        "chromium" => "Chromium",
        "brave" => "Brave Browser",
        "edge" => "Microsoft Edge",
        "vivaldi" => "Vivaldi",
        "firefox" => "Firefox",
        "zen" => "Zen Browser",
        "librewolf" => "LibreWolf",
        _ => return false,
    };
    Command::new("open")
        .args(["-a", app_name, target])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
}

#[cfg(windows)]
fn launch_browser_target(browser_id: &str, target: &str) -> bool {
    let rel_paths: &[&str] = match browser_id {
        "chrome" => &[r"Google\Chrome\Application\chrome.exe"],
        "brave" => &[r"BraveSoftware\Brave-Browser\Application\brave.exe"],
        "edge" => &[r"Microsoft\Edge\Application\msedge.exe"],
        "vivaldi" => &[r"Vivaldi\Application\vivaldi.exe"],
        "firefox" => &[r"Mozilla Firefox\firefox.exe"],
        "zen" => &[r"Zen Browser\zen.exe"],
        "librewolf" => &[r"LibreWolf\librewolf.exe"],
        _ => &[],
    };
    let roots = [
        std::env::var_os("PROGRAMFILES").map(PathBuf::from),
        std::env::var_os("PROGRAMFILES(X86)").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
    ];
    for root in roots.into_iter().flatten() {
        for rel in rel_paths {
            let exe = root.join(rel);
            if exe.is_file() {
                if Command::new(exe)
                    .arg(target)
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

/// Run the best available extension installation flow for `browser_id`:
/// - Uses IDM-style External Extension registration + Store page if store IDs are configured.
/// - Uses Firefox `.xpi` sideloading + native Add-on prompt if a Mozilla-signed `.xpi` is bundled.
/// - Otherwise launches the browser to its extensions page and returns the bundled folder path.
pub fn install_for_browser(
    browser_id: &str,
    dirs: &UserDirs,
    assets: Option<&ExtensionAssets>,
) -> io::Result<ExtensionInstallPlan> {
    let (browser_name, family, extensions_url) = browser_meta(browser_id)
        .ok_or_else(|| invalid_data(format!("Unsupported browser '{browser_id}'")))?;

    if family == "chromium" {
        let store = if browser_id == "edge" {
            edge_store_id()
                .map(|id| (id.clone(), EDGE_UPDATE_URL, format!("https://microsoftedge.microsoft.com/addons/detail/vidgrab/{id}")))
                .or_else(|| chrome_store_id().map(|id| (id.clone(), CHROME_UPDATE_URL, format!("https://chromewebstore.google.com/detail/vidgrab/{id}"))))
        } else {
            chrome_store_id().map(|id| (id.clone(), CHROME_UPDATE_URL, format!("https://chromewebstore.google.com/detail/vidgrab/{id}")))
        };

        if let Some((store_id, update_url, store_url)) = store {
            let registered_external = register_chromium_external(browser_id, &store_id, update_url, dirs)?;
            let browser_launched = launch_browser_target(browser_id, &store_url);
            let message = if browser_launched {
                format!("Registered {browser_name} external extension and opened the store listing — click Add / Enable in {browser_name}.")
            } else {
                format!("Registered {browser_name} external extension. Reopen {browser_name} and click Enable extension when prompted.")
            };
            return Ok(ExtensionInstallPlan {
                browser_id: browser_id.to_owned(),
                browser_name: browser_name.to_owned(),
                family: family.to_owned(),
                mode: "store_external".to_owned(),
                registered_external,
                browser_launched,
                folder_path: assets.map(|a| a.chromium_dir.to_string_lossy().into_owned()),
                extensions_url: extensions_url.to_owned(),
                store_url: Some(store_url),
                message,
            });
        }

        let folder = assets.map(|a| a.chromium_dir.to_string_lossy().into_owned());
        let browser_launched = launch_browser_target(browser_id, extensions_url);
        let message = match (&folder, browser_launched) {
            (Some(path), true) => format!(
                "Opened {browser_name} ({extensions_url}) and the bundled extension folder ({path}). Turn on Developer mode → Load unpacked → paste the copied path."
            ),
            (Some(path), false) => format!(
                "Opened the bundled extension folder ({path}). Open {extensions_url} in {browser_name}, turn on Developer mode → Load unpacked, and select this folder."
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
            registered_external: false,
            browser_launched,
            folder_path: folder,
            extensions_url: extensions_url.to_owned(),
            store_url: None,
            message,
        });
    }

    // Firefox / Zen / LibreWolf
    if let Some(xpi) = assets.and_then(|a| a.firefox_signed_xpi.as_ref()) {
        let sideloaded = sideload_firefox_xpi(xpi, dirs)?;
        let target = sideloaded.to_string_lossy().into_owned();
        let browser_launched = launch_browser_target(browser_id, &target);
        let message = if browser_launched {
            format!("Sideloaded the signed VidGrab add-on and opened {browser_name} — click Add when prompted.")
        } else {
            format!("Sideloaded the signed VidGrab add-on for {browser_name}. Reopen {browser_name} and enable VidGrab.")
        };
        return Ok(ExtensionInstallPlan {
            browser_id: browser_id.to_owned(),
            browser_name: browser_name.to_owned(),
            family: family.to_owned(),
            mode: "firefox_signed_xpi".to_owned(),
            registered_external: true,
            browser_launched,
            folder_path: Some(target),
            extensions_url: "about:addons".to_owned(),
            store_url: None,
            message,
        });
    }

    if let Some(amo_url) = firefox_amo_url() {
        let browser_launched = launch_browser_target(browser_id, &amo_url);
        return Ok(ExtensionInstallPlan {
            browser_id: browser_id.to_owned(),
            browser_name: browser_name.to_owned(),
            family: family.to_owned(),
            mode: "firefox_amo".to_owned(),
            registered_external: false,
            browser_launched,
            folder_path: assets
                .and_then(|a| a.firefox_dir.as_ref().or(Some(&a.root)))
                .map(|p| p.to_string_lossy().into_owned()),
            extensions_url: "about:addons".to_owned(),
            store_url: Some(amo_url),
            message: format!("Opened Mozilla Add-ons for {browser_name} — click Add to Firefox."),
        });
    }

    let ff_folder = assets
        .and_then(|a| a.firefox_dir.as_ref().or(Some(&a.root)))
        .map(|p| p.to_string_lossy().into_owned());
    let browser_launched = launch_browser_target(browser_id, extensions_url);
    let message = match (&ff_folder, browser_launched) {
        (Some(path), true) => format!(
            "Opened {browser_name} ({extensions_url}) and the bundled Firefox folder ({path}). Click Load Temporary Add-on… and pick manifest.json (or sign the .xpi on addons.mozilla.org for permanent 1-click install)."
        ),
        (Some(path), false) => format!(
            "Opened the bundled Firefox folder ({path}). Open {extensions_url} in {browser_name}, click Load Temporary Add-on…, and pick manifest.json."
        ),
        (None, _) => format!(
            "Open {extensions_url} in {browser_name} and load the packaged Firefox extension archive."
        ),
    };
    Ok(ExtensionInstallPlan {
        browser_id: browser_id.to_owned(),
        browser_name: browser_name.to_owned(),
        family: family.to_owned(),
        mode: "unpacked_guided".to_owned(),
        registered_external: false,
        browser_launched,
        folder_path: ff_folder,
        extensions_url: extensions_url.to_owned(),
        store_url: None,
        message,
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
    fn locates_packaged_chromium_firefox_and_signed_xpi_assets() {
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

        let assets = locate_assets(&app, &engine).expect("packaged extension assets");
        assert!(assets.chromium_dir.ends_with("extension/chromium"));
        assert!(assets.firefox_dir.as_ref().unwrap().ends_with("extension/firefox"));
        assert!(assets.firefox_zip.as_ref().unwrap().is_file());
        assert!(assets.firefox_signed_xpi.as_ref().unwrap().is_file());
        let _ = fs::remove_dir_all(&root);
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
}
